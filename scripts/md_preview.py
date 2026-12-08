"""把 README.md 渲染成自包含 HTML：只用标准库，支持标题/列表/表格/代码块/图片/粗体/行内码/链接/引用/分隔线。"""
import html
import re
import sys
from pathlib import Path

ROOT = Path(sys.argv[1]).resolve()
md_path = ROOT / "README.md"
out_path = ROOT / "README.html"

CSS = """
body{margin:0;background:#0d1117;color:#c9d1d9;font:16px/1.7 -apple-system,"Segoe UI","Microsoft YaHei",sans-serif}
.wrap{max-width:980px;margin:0 auto;padding:32px 24px 80px}
h1,h2,h3,h4{color:#e6edf3;line-height:1.3;margin:1.6em 0 .6em}
h1{font-size:2em;border-bottom:1px solid #30363d;padding-bottom:.3em;margin-top:0}
h2{font-size:1.5em;border-bottom:1px solid #21262d;padding-bottom:.3em}
h3{font-size:1.2em}
p{margin:.8em 0}
a{color:#58a6ff;text-decoration:none}
a:hover{text-decoration:underline}
code{background:#161b22;border:1px solid #30363d;border-radius:4px;padding:.15em .4em;font:.9em/1.4 Consolas,"Cascadia Mono",monospace;color:#e6edf3}
pre{background:#161b22;border:1px solid #30363d;border-radius:6px;padding:14px 16px;overflow:auto}
pre code{background:none;border:0;padding:0;display:block;white-space:pre}
table{border-collapse:collapse;margin:1em 0;display:block;overflow:auto}
th,td{border:1px solid #30363d;padding:7px 12px;text-align:left}
th{background:#161b22;color:#e6edf3;font-weight:600}
tr:nth-child(2n) td{background:#0f141a}
blockquote{margin:1em 0;padding:.2em 1em;border-left:4px solid #30363d;color:#8b949e}
img{max-width:100%;border:1px solid #30363d;border-radius:6px;margin:.6em 0;display:block}
ul,ol{padding-left:1.8em;margin:.6em 0}
li{margin:.3em 0}
hr{border:0;border-top:1px solid #30363d;margin:2em 0}
strong{color:#e6edf3}
"""


def inline(text: str) -> str:
    """行内语法：先把代码段和保护起来，避免被粗体/链接规则吃掉。"""
    parts = re.split(r"(`[^`]+`)", text)
    out = []
    for p in parts:
        if p.startswith("`") and p.endswith("`") and len(p) > 1:
            out.append("<code>" + html.escape(p[1:-1]) + "</code>")
            continue
        s = html.escape(p, quote=False)
        # 图片先于链接
        s = re.sub(
            r"!\[([^\]]*)\]\(([^)]+)\)",
            lambda m: f'<img src="{html.escape(m.group(2), quote=True)}" alt="{html.escape(m.group(1))}">',
            s,
        )
        s = re.sub(
            r"\[([^\]]+)\]\(([^)]+)\)",
            lambda m: f'<a href="{html.escape(m.group(2), quote=True)}">{m.group(1)}</a>',
            s,
        )
        s = re.sub(r"\*\*([^*]+)\*\*", r"<strong>\1</strong>", s)
        out.append(s)
    return "".join(out)


def split_row(line: str) -> list[str]:
    line = line.strip().strip("|")
    return [c.strip() for c in line.split("|")]


def convert(md: str) -> str:
    lines = md.splitlines()
    i = 0
    html_parts: list[str] = []
    list_stack: list[str] = []  # 记录当前打开的 ul/ol

    def close_lists():
        while list_stack:
            html_parts.append(f"</{list_stack.pop()}>")

    while i < len(lines):
        line = lines[i]
        stripped = line.strip()

        # 代码块
        if stripped.startswith("```"):
            close_lists()
            i += 1
            code_lines = []
            while i < len(lines) and not lines[i].strip().startswith("```"):
                code_lines.append(lines[i])
                i += 1
            i += 1
            html_parts.append("<pre><code>" + html.escape("\n".join(code_lines)) + "</code></pre>")
            continue

        # 空行
        if not stripped:
            close_lists()
            i += 1
            continue

        # 分隔线
        if re.fullmatch(r"(-{3,}|\*{3,}|_{3,})", stripped):
            close_lists()
            html_parts.append("<hr>")
            i += 1
            continue

        # 标题
        m = re.match(r"(#{1,6})\s+(.*)", stripped)
        if m:
            close_lists()
            level = len(m.group(1))
            html_parts.append(f"<h{level}>{inline(m.group(2).strip())}</h{level}>")
            i += 1
            continue

        # 表格：当前行含 | 且下一行是分隔行
        if "|" in stripped and i + 1 < len(lines) and re.match(r"\|?\s*:?-{2,}", lines[i + 1].strip()):
            close_lists()
            header = split_row(stripped)
            i += 2
            rows = []
            while i < len(lines) and "|" in lines[i]:
                rows.append(split_row(lines[i]))
                i += 1
            cells = "".join(f"<th>{inline(c)}</th>" for c in header)
            body = "".join(
                "<tr>" + "".join(f"<td>{inline(c)}</td>" for c in r) + "</tr>" for r in rows
            )
            html_parts.append(f"<table><thead><tr>{cells}</tr></thead><tbody>{body}</tbody></table>")
            continue

        # 引用
        if stripped.startswith(">"):
            close_lists()
            quote = []
            while i < len(lines) and lines[i].strip().startswith(">"):
                quote.append(lines[i].strip()[1:].strip())
                i += 1
            inner = convert("\n".join(quote))
            html_parts.append(f"<blockquote>{inner}</blockquote>")
            continue

        # 列表
        m = re.match(r"(\s*)(?:([-*+])|(\d+\.))\s+(.*)", line)
        if m:
            indent = len(m.group(1))
            kind = "ol" if m.group(3) else "ul"
            depth = indent // 2 + 1
            if not list_stack:
                list_stack.append(kind)
                html_parts.append(f"<{kind}>")
            elif len(list_stack) < depth or (len(list_stack) == depth and list_stack[-1] != kind):
                # 简化处理：同层切换类型时先关后开
                if len(list_stack) == depth and list_stack[-1] != kind:
                    html_parts.append(f"</{list_stack.pop()}>")
                list_stack.append(kind)
                html_parts.append(f"<{kind}>")
            html_parts.append(f"<li>{inline(m.group(4))}</li>")
            i += 1
            continue

        # 普通段落（合并连续行）
        close_lists()
        para = [stripped]
        i += 1
        while i < len(lines) and lines[i].strip() and not re.match(
            r"(#{1,6}\s|```|>|(\s*)(?:[-*+]\s|\d+\.\s))", lines[i]
        ) and "|" not in lines[i]:
            para.append(lines[i].strip())
            i += 1
        html_parts.append("<p>" + inline(" ".join(para)) + "</p>")

    close_lists()
    return "\n".join(html_parts)


def main():
    md = md_path.read_text(encoding="utf-8")
    body = convert(md)
    out = f"""<!doctype html>
<html lang="zh-CN"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>README 预览 · SubPlayer</title>
<style>{CSS}</style></head>
<body><div class="wrap">{body}</div></body></html>"""
    out_path.write_text(out, encoding="utf-8")
    print(f"OK -> {out_path}")


if __name__ == "__main__":
    main()
