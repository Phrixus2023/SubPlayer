"""术语表：把固定译法钉住的最小机制。

翻译是逐批交给模型的，同一部片子里的人名、番剧名、专有设备名很容易在
不同批次里译成不同的写法（「ルフィ」这批是「路飞」、下批变「鲁夫」）。
上一批结尾做上下文只能压住相邻批次，隔得远就散了。

术语表按「先全局、后本片」的顺序叠加读取：

    %APPDATA%/SubPlayer/glossary.tsv          全局表，所有任务共用（界面里可以编）
    <媒体或字幕同目录>/<同名>.glossary.tsv     这部片专用，例如 ja_clip.mkv.glossary.tsv
    <媒体或字幕同目录>/subplayer.glossary.tsv  整个目录共用

后读到的同名词条覆盖先读到的——本片的写法压过全局的写法。

格式：制表符分隔两列，「原词<TAB>译词」。为了手写方便，也认
「原词 = 译词」「原词,译词」「原词，译词」这几种常见写法；
`#` 开头的行是注释，空行忽略，单列的行也忽略。

只在某一条术语的字面出现在本批原文里时才注入，避免把几十条术语
全塞进 4K 上下文——那是几批翻译的预算。
"""

from __future__ import annotations

import logging
import os

log = logging.getLogger("subplayer.glossary")

MAX_ENTRIES = 40          # 单批最多注入多少条，防止术语表本身挤占正文预算
DIR_NAME = "subplayer.glossary.tsv"
APP_DIR = "SubPlayer"     # 全局表所在目录（%APPDATA%/SubPlayer）
GLOBAL_NAME = "glossary.tsv"


def global_path() -> str:
    """全局术语表路径：和界面同一条规则（Windows 走 APPDATA）。"""
    base = os.environ.get("APPDATA")
    if not base:
        base = os.path.join(os.path.expanduser("~"), ".config")
    return os.path.join(base, APP_DIR, GLOBAL_NAME)


def _candidates(media_path: str) -> list[str]:
    """本片相关的术语表路径：同名优先，其次目录级。"""
    if not media_path:
        return []
    path = os.path.abspath(media_path)
    folder = os.path.dirname(path)
    stem = os.path.splitext(os.path.basename(path))[0]
    out = []
    if folder and stem:
        out.append(os.path.join(folder, f"{stem}.glossary.tsv"))
        # 用视频名建的术语表也要认：用户更可能对着视频命名
        out.append(os.path.join(folder, os.path.basename(path) + ".glossary.tsv"))
    if folder:
        out.append(os.path.join(folder, DIR_NAME))
    return out



def _split_line(line: str) -> tuple[str, str] | None:
    """拆一行为 (原词, 译词)；拆不出或原文为空则 None。"""
    text = line.strip()
    if not text or text.startswith("#"):
        return None
    for sep in ("\t", "=", "，", ","):
        if sep in text:
            left, _, right = text.partition(sep)
            src, dst = left.strip(), right.strip()
            if src and dst:
                return src, dst
            return None
    # 只有一列：没有译法，等同注释
    return None


def parse(text: str) -> list[tuple[str, str]]:
    """解析术语表正文，保持顺序并去掉重复原词（后写的覆盖先写的）。"""
    seen: dict[str, str] = {}
    for line in text.splitlines():
        row = _split_line(line)
        if row is None:
            continue
        src, dst = row
        seen[src] = dst
    return list(seen.items())


def load(media_path: str) -> list[tuple[str, str]]:
    """读全局表 + 本片术语表，按「先全局后本片」叠加；同名词条后者覆盖。

    找不到文件跳过，读失败只记日志。编码优先 UTF-8（带不带 BOM 都吃），
    失败再按 GBK 试一次——中文用户用记事本另存很容易存成 ANSI。
    """
    entries: list[tuple[str, str]] = []
    index: dict[str, int] = {}
    for path in [global_path()] + _candidates(media_path):
        if not os.path.isfile(path):
            continue
        for src, dst in _read(path):
            if src in index:
                entries[index[src]] = (src, dst)
            else:
                index[src] = len(entries)
                entries.append((src, dst))
    if entries:
        log.info("术语表共 %d 条（全局 + 本片）", len(entries))
    return entries


def _read(path: str) -> list[tuple[str, str]]:
    """读一个术语表文件；读不出来记日志并返回空列表。"""
    try:
        with open(path, "rb") as f:
            raw = f.read()
    except OSError as e:
        log.warning("读取术语表失败 %s: %s", path, e)
        return []
    for enc in ("utf-8-sig", "gbk"):
        try:
            return parse(raw.decode(enc))
        except UnicodeDecodeError:
            continue
    log.warning("术语表编码无法识别（按 UTF-8 存一次即可）: %s", path)
    return []


def hits(entries: list[tuple[str, str]], lines: list[str],
         limit: int = MAX_ENTRIES) -> list[tuple[str, str]]:
    """只留下在本批原文里真的出现的术语。

    匹配用子串：日语、中文没有词边界，子串是唯一稳的办法；
    拉丁文字术语做大小写不敏感，避免 "Luffy"/"luffy" 漏掉。
    """
    if not entries or not lines:
        return []
    blob = "\n".join(lines)
    lower = blob.lower()
    out: list[tuple[str, str]] = []
    for src, dst in entries:
        if src in blob or src.lower() in lower:
            out.append((src, dst))
            if len(out) >= limit:
                break
    return out


def as_prompt(entries: list[tuple[str, str]]) -> str:
    """拼成注入用的提示段；空列表给空串，调用方据此决定要不要加。"""
    if not entries:
        return ""
    rows = "\n".join(f"· {src} → {dst}" for src, dst in entries)
    return ("术语表（原文出现下列词时，译文必须使用给定译法，不得改写或另起译名）：\n"
            + rows)


def reserve_chars(entries: list[tuple[str, str]]) -> int:
    """估算这段术语表占多少字符预算（提示语 + 每行）。"""
    if not entries:
        return 0
    return 40 + sum(len(s) + len(d) + 5 for s, d in entries)
