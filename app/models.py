"""模型设置：识别权重和翻译权重各用哪一个。

两件事分开：**扫清单**（`models/` 目录里有什么）和**存选择**（`work/model_settings.json`）。
目录长什么样就按这个认：

- **识别模型**：主权重（名字或目录里带 `asr`）+ 同目录的 `mmproj-*.gguf` 投影。
  投影文件名去掉 `mmproj-` 前缀后和主权重同名，就是配套的那份；只有一个投影时也认。
- **其余 gguf**：当翻译模型（对话模型，如 Hy-MT3）。

切换只决定「下次启动用哪个」——正在跑的侧车由调用方停掉（见 `main.set_models`），
下一次转录/翻译按新设置拉起，不会出现「界面写着 A、实际跑着 B」。
"""
from __future__ import annotations

import json
import os

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
MODELS_DIR = os.path.join(ROOT, "models")
SETTINGS_FILE = os.path.join(ROOT, "work", "model_settings.json")

# 没设置过时的默认权重（就是之前写死在代码里那两份）
DEFAULT_ASR = "models/qwen3-asr-ja/Qwen3-ASR-1.7B-JA-Q8_0.gguf"
DEFAULT_MT = "models/hy-mt3-7b/Hy-MT3-7B-Q4_K_M.gguf"


# ---------- 路径 ----------

def _rel(path: str, root: str) -> str:
    """仓库内相对路径，统一用正斜杠（JSON 里好看，换平台也不变）。"""
    return os.path.relpath(path, root).replace(os.sep, "/")


def resolve(key: str, root: str = ROOT) -> str | None:
    """把相对 key 还原成绝对路径。

    绝对路径、盘符、`..` 一律拒绝——这个 key 是从 HTTP 来的，
    不挡住就等于让外部指定任意文件给 llama-server 加载。
    """
    key = (key or "").strip().replace("\\", "/")
    if not key or key.startswith("/") or ":" in key:
        return None
    parts = [p for p in key.split("/") if p not in ("", ".")]
    if not parts or any(p == ".." for p in parts):
        return None
    return os.path.join(root, *parts)


def _size_label(size: int) -> str:
    gb = size / float(1024 ** 3)
    if gb >= 0.1:
        return f"{gb:.1f} GB"
    return f"{max(size, 0) / float(1024 ** 2):.0f} MB"


def _looks_like_asr(name: str, folder: str) -> bool:
    words = f"{name} {folder}".lower()
    return any(tag in words for tag in ("asr", "whisper", "sensevoice", "paraformer"))


def _projection_for(name: str, projs: list[str]) -> str | None:
    """按「去掉 mmproj- 前缀同名」找配套投影；只有一个投影时也认它。"""
    low = name.lower()
    for p in projs:
        stem = p[len("mmproj-"):] if p.lower().startswith("mmproj-") else ""
        if stem and stem.lower() == low:
            return p
    return projs[0] if len(projs) == 1 else None


# ---------- 扫描 ----------

def scan(models_dir: str = MODELS_DIR, root: str = ROOT) -> dict:
    """扫目录，返回 `{"asr": [...], "mt": [...]}`。

    每项：`{key, name, dir, size, usable, mmproj, note}`；`key` 是仓库内相对路径。
    识别模型缺 `mmproj` 时 `usable=False` 并给一句 `note`——这种权重 llama-server
    起不来，界面上要标出来而不是让人选了再报错。
    """
    asr: list[dict] = []
    mt: list[dict] = []
    if not os.path.isdir(models_dir):
        return {"asr": asr, "mt": mt}

    for folder, dirs, files in os.walk(models_dir):
        dirs.sort()
        ggufs = sorted(f for f in files if f.lower().endswith(".gguf"))
        if not ggufs:
            continue
        projs = [f for f in ggufs if f.lower().startswith("mmproj")]
        mains = [f for f in ggufs if f not in projs]
        folder_name = os.path.basename(folder)
        for name in mains:
            full = os.path.join(folder, name)
            is_asr = _looks_like_asr(name, folder_name)
            entry = {
                "key": _rel(full, root),
                "name": name,
                "dir": _rel(folder, root),
                "size": _size_label(os.path.getsize(full)),
                "usable": True,
                "mmproj": None,
                "note": "",
            }
            if is_asr:
                pick = _projection_for(name, projs)
                if pick:
                    entry["mmproj"] = _rel(os.path.join(folder, pick), root)
                else:
                    entry["usable"] = False
                    entry["note"] = "缺 mmproj 投影，起不来"
                asr.append(entry)
            else:
                mt.append(entry)

    asr.sort(key=lambda e: (not e["usable"], e["name"]))
    mt.sort(key=lambda e: e["name"])
    return {"asr": asr, "mt": mt}


def find(entries: list[dict], key: str) -> dict | None:
    for e in entries:
        if e["key"] == key:
            return e
    return None


# ---------- 选择 ----------

def _read(settings_file: str) -> dict:
    """读设置。坏文件当没设置过——一个偏好文件不该让服务起不来。"""
    try:
        with open(settings_file, encoding="utf-8") as f:
            data = json.load(f)
        return data if isinstance(data, dict) else {}
    except (OSError, ValueError):
        return {}


def _write(settings_file: str, data: dict) -> None:
    os.makedirs(os.path.dirname(settings_file), exist_ok=True)
    tmp = settings_file + ".tmp"
    with open(tmp, "w", encoding="utf-8") as f:
        json.dump(data, f, ensure_ascii=False, indent=2)
    os.replace(tmp, settings_file)


def current(models_dir: str = MODELS_DIR, settings_file: str = SETTINGS_FILE,
            root: str = ROOT) -> dict:
    """当前选择 `{"asr": key, "mt": key}`。

    选的那份被删了/不是 gguf 了，就回落到默认权重；默认也没有，退回清单里第一个能用的——
    否则会一直指着一个不存在的文件，报错还看不懂。
    """
    data = _read(settings_file)
    catalog = scan(models_dir, root)

    def pick(kind: str, saved: str | None, default: str) -> str:
        entries = catalog[kind]
        for candidate in (saved, default):
            if not candidate:
                continue
            hit = find(entries, candidate)
            if hit and hit["usable"]:
                return hit["key"]
            # 清单里没扫到（权重放在 models/ 之外），但文件真在就还是认它
            path = resolve(candidate, root)
            if hit is None and path and os.path.exists(path):
                return candidate
        for e in entries:
            if e["usable"]:
                return e["key"]
        return saved or default

    return {
        "asr": pick("asr", data.get("asr"), DEFAULT_ASR),
        "mt": pick("mt", data.get("mt"), DEFAULT_MT),
    }


def set_settings(asr: str | None = None, mt: str | None = None,
                 models_dir: str = MODELS_DIR, settings_file: str = SETTINGS_FILE,
                 root: str = ROOT) -> dict:
    """改选择并落盘，返回改完后的 `current()`。

    只接受清单里出现且 `usable` 的 key——界面能点到的就是这些；
    真传了别的（手改的 JSON、旧版本客户端）就明确报错，别默默换成别的权重。
    """
    catalog = scan(models_dir, root)
    patch: dict = {}
    for kind, key in (("asr", asr), ("mt", mt)):
        if key is None:
            continue
        hit = find(catalog[kind], key)
        if hit is None:
            raise ValueError(f"没有这个{'识别' if kind == 'asr' else '翻译'}模型：{key}")
        if not hit["usable"]:
            raise ValueError(f"{hit['name']} 不可用：{hit['note'] or '缺少配套文件'}")
        patch[kind] = hit["key"]

    if patch:
        data = _read(settings_file)
        data.update(patch)
        _write(settings_file, data)
    return current(models_dir, settings_file, root)


# ---------- 给推理侧用 ----------

def asr_paths(models_dir: str = MODELS_DIR, settings_file: str = SETTINGS_FILE,
              root: str = ROOT) -> tuple[str, str]:
    """当前识别权重的 (主权重, mmproj)；缺投影时第二项是空串。"""
    key = current(models_dir, settings_file, root)["asr"]
    catalog = scan(models_dir, root)
    hit = find(catalog["asr"], key)
    if hit and hit["mmproj"]:
        return resolve(key, root) or "", resolve(hit["mmproj"], root) or ""
    path = resolve(key, root) or ""
    return path, ""


def mt_path(models_dir: str = MODELS_DIR, settings_file: str = SETTINGS_FILE,
            root: str = ROOT) -> str:
    """当前翻译权重。环境变量 `SUBT_MT_MODEL` 仍然优先（调试/临时试权重用）。"""
    env = os.environ.get("SUBT_MT_MODEL")
    if env:
        return env
    return resolve(current(models_dir, settings_file, root)["mt"], root) or ""
