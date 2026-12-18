"""极简 HTTP 路由层：Starlette 路由 + 自带的请求校验，不依赖 FastAPI/pydantic。

main.py 的写法保持不变（`@app.get` / `@app.post` / `@app.put`，路径里带 `{name}`），
handler 的参数注入规则在这里实现：

  路径参数      ← request.path_params
  Request      ← request 本身
  Schema 子类  ← 请求体 JSON（校验失败 422，与原先 FastAPI 的语义一致）
  其余带默认值  ← query string，缺省取默认值

`Schema` 只实现本项目用到的三件事：字段类型转换、`Literal` 枚举校验、
`extra = "forbid"` 拒绝未知字段。同步 handler 丢进 threadpool，和 FastAPI 一致。
"""
from __future__ import annotations

import inspect
import json
import logging
import types
from typing import Any, Literal, Union, get_args, get_origin, get_type_hints
from urllib.parse import urlsplit

from starlette.applications import Starlette
from starlette.concurrency import run_in_threadpool
from starlette.requests import Request
from starlette.responses import JSONResponse, Response
from starlette.routing import Route

log = logging.getLogger("subplayer.http")

_MISSING = object()


# ---------- 请求模型 ----------

class ValidationError(Exception):
    """校验失败。errors 沿用 FastAPI 的形状：[{loc, msg, type}]。"""

    def __init__(self, errors: list[dict]):
        self.errors = errors
        super().__init__("validation failed")


def _optional_inner(ann: Any) -> Any:
    """`X | None` → X；其它原样返回。"""
    origin = get_origin(ann)
    if origin is Union or origin is types.UnionType:
        args = [a for a in get_args(ann) if a is not type(None)]
        if len(args) == 1:
            return args[0]
    return ann


def _is_optional(ann: Any) -> bool:
    origin = get_origin(ann)
    return (origin is Union or origin is types.UnionType) and type(None) in get_args(ann)


def _coerce(ann: Any, value: Any, errors: list[dict], loc: list) -> Any:
    """按注解做窄类型校验。只覆盖本项目声明过的类型。"""
    if _is_optional(ann):
        if value is None:
            return None
        return _coerce(_optional_inner(ann), value, errors, loc)

    if ann is bool:
        if isinstance(value, bool):
            return value
        if isinstance(value, int) and value in (0, 1):
            return bool(value)
    elif ann is int:
        if isinstance(value, bool):
            pass
        elif isinstance(value, int):
            return value
        elif isinstance(value, float) and value.is_integer():
            return int(value)
        elif isinstance(value, str):
            try:
                return int(value)
            except ValueError:
                pass
    elif ann is float:
        if isinstance(value, bool):
            pass
        elif isinstance(value, (int, float)):
            return float(value)
        elif isinstance(value, str):
            try:
                return float(value)
            except ValueError:
                pass
    elif ann is str:
        if isinstance(value, str):
            return value
    else:
        origin = get_origin(ann)
        if origin is Literal:
            if value in get_args(ann):
                return value
        elif origin is list:
            if isinstance(value, list):
                inner = get_args(ann)[0]
                out = []
                for i, item in enumerate(value):
                    out.append(_coerce(inner, item, errors, [*loc, i]))
                return out
        elif isinstance(ann, type) and issubclass(ann, Schema):
            if isinstance(value, dict):
                try:
                    return ann.model_validate(value)
                except ValidationError as exc:
                    errors.extend({**e, "loc": [*loc, *e["loc"]]} for e in exc.errors)
                    return None
        else:
            # 未声明的注解：不做校验，原样放行
            return value

    errors.append({"loc": loc, "msg": f"类型不符，期望 {getattr(ann, '__name__', str(ann))}",
                   "type": "type_error"})
    return None


def _coerce_query(ann: Any, raw: str, errors: list[dict], loc: list) -> Any:
    """query string 里的值永远先是字符串。

    bool 要单独认 `1/0/true/false/on/off/yes/no`，其余类型（int/float/str/
    Literal）直接交给 `_coerce`，它本来就支持从字符串解析。
    """
    if _is_optional(ann):
        return _coerce_query(_optional_inner(ann), raw, errors, loc)
    if ann is bool:
        text = raw.strip().lower()
        if text in {"1", "true", "yes", "on"}:
            return True
        if text in {"0", "false", "no", "off"}:
            return False
        errors.append({"loc": loc, "msg": "类型不符，期望 bool", "type": "type_error"})
        return None
    return _coerce(ann, raw, errors, loc)


class Schema:
    """请求模型基类。字段来自类注解，默认值来自类属性。"""

    extra = "ignore"          # 设为 "forbid" 时拒绝未知字段
    _fields_cache: dict | None = None

    def __init__(self, **values: Any) -> None:
        for name, value in values.items():
            setattr(self, name, value)

    @classmethod
    def _fields(cls) -> dict[str, tuple[Any, Any]]:
        cached = cls.__dict__.get("_fields_cache")
        if cached is not None:
            return cached
        fields: dict[str, tuple[Any, Any]] = {}
        for klass in reversed(cls.__mro__):
            if klass is Schema or not issubclass(klass, Schema):
                continue
            # 模块里普遍开了 `from __future__ import annotations`，注解是字符串，
            # 必须用 get_type_hints 解析成真实类型，否则 list[SegmentIn] 认不出来
            try:
                resolved = get_type_hints(klass)
            except Exception:  # noqa: BLE001  解析不了就退回原始注解
                resolved = {}
            for name, ann in getattr(klass, "__annotations__", {}).items():
                if name == "extra" or name.startswith("_"):
                    continue
                fields[name] = (resolved.get(name, ann), klass.__dict__.get(name, _MISSING))
        cls._fields_cache = fields
        return fields

    @classmethod
    def model_validate(cls, data: Any) -> "Schema":
        if not isinstance(data, dict):
            raise ValidationError([{"loc": [], "msg": "请求体必须是 JSON 对象",
                                    "type": "dict_type"}])
        fields = cls._fields()
        errors: list[dict] = []
        values: dict[str, Any] = {}
        for name, (ann, default) in fields.items():
            if name in data:
                values[name] = _coerce(ann, data[name], errors, [name])
            elif default is not _MISSING:
                values[name] = default
            else:
                errors.append({"loc": [name], "msg": "字段缺失", "type": "missing"})
        if cls.extra == "forbid":
            for key in data:
                if key not in fields:
                    errors.append({"loc": [key], "msg": "未知字段", "type": "extra_forbidden"})
        if errors:
            raise ValidationError(errors)
        return cls(**values)

    def model_dump(self, exclude_none: bool = False) -> dict[str, Any]:
        out: dict[str, Any] = {}
        for name in self._fields():
            value = getattr(self, name, None)
            if isinstance(value, Schema):
                value = value.model_dump(exclude_none=exclude_none)
            elif isinstance(value, list):
                value = [v.model_dump(exclude_none=exclude_none)
                         if isinstance(v, Schema) else v for v in value]
            if exclude_none and value is None:
                continue
            out[name] = value
        return out


# ---------- 应用 ----------

def _local_hostname(host: str) -> bool:
    return host.lower() in {"127.0.0.1", "localhost", "::1", "[::1]"}


def _effective_port(scheme: str, port: int | None) -> int:
    if port is not None:
        return port
    return 443 if scheme == "https" else 80


def _host_allowed(host_header: str, server_port: int | None) -> bool:
    """Host 只允许本机和当前端口，阻断 DNS rebinding。"""
    try:
        parsed = urlsplit("//" + host_header.strip())
        if (
            not parsed.hostname
            or not _local_hostname(parsed.hostname)
            or parsed.username is not None
            or parsed.password is not None
        ):
            return False
        if server_port is None:
            return True
        # 默认端口在 Host 里经常省略；其它端口必须显式且完全一致。
        return _effective_port("http", parsed.port) == server_port
    except ValueError:
        return False


def _origin_allowed(origin: str | None, host_header: str, scheme: str = "http") -> bool:
    """浏览器跨源写请求一律拒绝；无 Origin 的本机客户端/播放器不受影响。"""
    if not origin:
        return True
    try:
        parsed = urlsplit(origin)
        current = urlsplit("//" + host_header.strip())
        scheme = scheme.lower()
        if (
            parsed.scheme not in {"http", "https"}
            or parsed.scheme.lower() != scheme
            or not parsed.hostname
            or not _local_hostname(parsed.hostname)
            or parsed.username is not None
            or parsed.password is not None
            or not current.hostname
            or not _local_hostname(current.hostname)
        ):
            return False
        # scheme + host + port 三项都相同；localhost 与 127.0.0.1 不同源，
        # 避免恶意本机网页借另一个本地端口发起写操作。
        return (
            parsed.hostname.lower() == current.hostname.lower()
            and _effective_port(parsed.scheme.lower(), parsed.port)
            == _effective_port(scheme, current.port)
        )
    except ValueError:
        return False


class App:
    """替身：注册路由，最后把自己当成 ASGI 应用交给 uvicorn。"""

    def __init__(self, title: str = "", version: str = "", **_: Any) -> None:
        self.title = title
        self.version = version
        self._routes: list[Route] = []
        self._app: Starlette | None = None

    def get(self, path: str):
        return self._register(["GET"], path)

    def post(self, path: str):
        return self._register(["POST"], path)

    def put(self, path: str):
        return self._register(["PUT"], path)

    def delete(self, path: str):
        return self._register(["DELETE"], path)

    def _register(self, methods: list[str], path: str):
        def deco(handler):
            self._routes.append(Route(path, self._make_endpoint(handler), methods=methods))
            return handler

        return deco

    def _make_endpoint(self, handler):
        try:
            hints = get_type_hints(handler)
        except Exception:  # noqa: BLE001  注解解析失败就退回原始注解
            hints = {}
        params = inspect.signature(handler).parameters
        is_async = inspect.iscoroutinefunction(handler)

        async def endpoint(request: Request) -> Response:
            kwargs: dict[str, Any] = {}
            body: Any = _MISSING
            for name, param in params.items():
                hint = hints.get(name, param.annotation)
                if name in request.path_params:
                    kwargs[name] = request.path_params[name]
                    continue
                if hint is Request or (isinstance(hint, type) and issubclass(hint, Request)):
                    kwargs[name] = request
                    continue
                if isinstance(hint, type) and issubclass(hint, Schema):
                    if body is _MISSING:
                        raw = await request.body()
                        try:
                            body = json.loads(raw) if raw else {}
                        except ValueError as exc:
                            return JSONResponse(
                                {"detail": f"请求体不是合法 JSON：{exc}"}, status_code=422
                            )
                    try:
                        kwargs[name] = hint.model_validate(body)
                    except ValidationError as exc:
                        return JSONResponse({"detail": exc.errors}, status_code=422)
                    continue
                if name in request.query_params:
                    # query 参数也要按注解校验：`?force=0` 不能因为非空就当 True
                    q_errors: list[dict] = []
                    kwargs[name] = _coerce_query(
                        hint, request.query_params[name], q_errors, [name]
                    )
                    if q_errors:
                        return JSONResponse({"detail": q_errors}, status_code=422)
                else:
                    kwargs[name] = (
                        None if param.default is inspect.Parameter.empty else param.default
                    )
            result = await handler(**kwargs) if is_async else await run_in_threadpool(
                handler, **kwargs
            )
            if isinstance(result, Response):
                return result
            return JSONResponse(result)

        endpoint.__name__ = getattr(handler, "__name__", "endpoint")
        return endpoint

    def _build(self) -> Starlette:
        if self._app is None:
            self._app = Starlette(routes=self._routes)
        return self._app

    async def __call__(self, scope, receive, send):
        if scope.get("type") == "http":
            headers = {
                key.decode("latin-1").lower(): value.decode("latin-1")
                for key, value in scope.get("headers", [])
            }
            server = scope.get("server")
            server_host = server[0] if server else None
            server_port = server[1] if server and len(server) > 1 else None
            host = headers.get("host", "")
            # TestClient 的默认 testserver 不是网络监听地址；真实回环服务
            # 必须使用 localhost/127.0.0.1，阻止 DNS rebinding。
            loopback_service = server_host is None or _local_hostname(server_host)
            if loopback_service and server_host is not None and not _host_allowed(host, server_port):
                response = JSONResponse({"detail": "非法 Host"}, status_code=403)
                await response(scope, receive, send)
                return
            if scope.get("method", "GET").upper() not in {"GET", "HEAD", "OPTIONS"}:
                if not _origin_allowed(headers.get("origin"), host, scope.get("scheme", "http")):
                    response = JSONResponse({"detail": "拒绝跨源写请求"}, status_code=403)
                    await response(scope, receive, send)
                    return
        await self._build()(scope, receive, send)
