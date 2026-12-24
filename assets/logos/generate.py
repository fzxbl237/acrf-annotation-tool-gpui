"""Generate the 10 aCRF logo concepts as standalone SVGs plus a self-contained gallery page."""
import base64
import os

OUT = os.path.dirname(os.path.abspath(__file__))

DARK = "#1F2228"
INK = "#171A20"
MUTED = "#37393F"
MID = "#4C4F53"
LIGHT = "#E9ECF1"
SOFT = "#C7CED9"
BLUE = "#4CC2FF"

COLS = [132, 194, 256, 318, 380]
ROWS = [190, 252, 314, 376]

BASE_DEFS = (
    '<defs>'
    '<linearGradient id="bg" x1="0" y1="0" x2="0" y2="1">'
    '<stop offset="0" stop-color="#282D36"/><stop offset="1" stop-color="#191C22"/></linearGradient>'
    '<linearGradient id="blue" x1="0" y1="0" x2="1" y2="1">'
    '<stop offset="0" stop-color="#66CFFF"/><stop offset="1" stop-color="#2AA4EF"/></linearGradient>'
    '<filter id="soft" x="-80%" y="-80%" width="260%" height="260%">'
    '<feGaussianBlur stdDeviation="16"/></filter>'
    '<filter id="drop" x="-40%" y="-40%" width="180%" height="190%">'
    '<feDropShadow dx="0" dy="10" stdDeviation="12" flood-color="#000000" flood-opacity="0.38"/></filter>'
    '</defs>'
)

COLOR = {"m": MUTED, "d": MID, "w": LIGHT, "b": "url(#blue)", "s": SOFT, "c": "#C7CFDB", "h": "#B7DFF7", "g": "#6FCBFF"}


def badge_bg():
    return (
        '<rect x="56" y="56" width="400" height="400" rx="104" fill="url(#bg)"/>'
        '<rect x="57" y="57" width="398" height="398" rx="103" fill="none" '
        'stroke="#FFFFFF" stroke-opacity="0.07" stroke-width="2"/>'
    )


def header_squares(x=112, y=112, s=28, rx=8, second="#8E97A6", third="#6B7381"):
    return (
        f'<rect x="{x}" y="{y}" width="{s}" height="{s}" rx="{rx}" fill="url(#blue)"/>'
        f'<rect x="{x + 40}" y="{y}" width="{s}" height="{s}" rx="{rx}" fill="{second}"/>'
        f'<rect x="{x + 80}" y="{y}" width="{s}" height="{s}" rx="{rx}" fill="{third}"/>'
    )


def grid(pattern, cols=COLS, rows=ROWS, r=20, glow=True):
    out = []
    if glow:
        for ri, row in enumerate(pattern):
            for ci, ch in enumerate(row):
                if ch == "b":
                    out.append(
                        f'<circle cx="{cols[ci]}" cy="{rows[ri]}" r="{r}" fill="{BLUE}" '
                        f'opacity="0.55" filter="url(#soft)"/>'
                    )
    for ri, row in enumerate(pattern):
        for ci, ch in enumerate(row):
            if ch == " ":
                continue
            out.append(f'<circle cx="{cols[ci]}" cy="{rows[ri]}" r="{r}" fill="{COLOR[ch]}"/>')
    return "".join(out)


def svg(body, defs="", w=512, h=512, vb="0 0 512 512", bg=None):
    back = f'<rect width="{w}" height="{h}" fill="{bg}"/>' if bg else ""
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="{vb}" width="{w}" height="{h}">'
        f"{defs}{back}{body}</svg>"
    )


def badge_mark(pattern=None):
    return BASE_DEFS + badge_bg() + header_squares() + grid(pattern or ["mmmmm", "mmmmb", "mwmwb", "wwwwb"])


# 01 ---------------------------------------------------------------- Matrix
def logo_01():
    return svg(badge_mark())


# 02 ---------------------------------------------------------------- CRF form sheet
def logo_02():
    d = [BASE_DEFS, badge_bg()]
    d.append('<rect x="128" y="104" width="256" height="304" rx="26" fill="#F5F7FA"/>')
    # header chips on the sheet
    for i, (x, c) in enumerate([(158, "url(#blue)"), (190, "#A9B3C2"), (222, "#CBD3DE")]):
        d.append(f'<rect x="{x}" y="134" width="22" height="22" rx="6" fill="{c}"/>')
    rows = [188, 242, 296, 350]
    for i, y in enumerate(rows):
        hot = i == 2
        d.append(f'<rect x="158" y="{y + 9}" width="14" height="14" rx="4" fill="{"url(#blue)" if hot else "#AEB8C7"}"/>')
        d.append(
            f'<rect x="186" y="{y}" width="170" height="32" rx="9" fill="{"url(#blue)" if hot else "#E2E7EF"}"/>'
        )
    # annotation chip attached to the highlighted field
    d.append('<rect x="390" y="288" width="50" height="50" rx="15" fill="url(#blue)" filter="url(#drop)"/>')
    d.append(
        '<path d="M404 314 L414 324 L427 305" fill="none" stroke="#FFFFFF" '
        'stroke-width="5.5" stroke-linecap="round" stroke-linejoin="round"/>'
    )
    return svg("".join(d))


# 03 ---------------------------------------------------------------- Bracket focus (light)
def logo_03():
    d = []
    d.append('<rect x="56" y="56" width="400" height="400" rx="104" fill="#FFFFFF"/>')
    d.append('<rect x="63" y="63" width="386" height="386" rx="97" fill="none" stroke="#1F2228" stroke-width="14"/>')
    b = 'fill="none" stroke="#1F2228" stroke-width="16" stroke-linecap="round" stroke-linejoin="round"'
    d.append(f'<path d="M136 186 L136 154 Q136 136 154 136 L186 136" {b}/>')
    d.append(f'<path d="M326 136 L358 136 Q376 136 376 154 L376 186" {b}/>')
    d.append(f'<path d="M136 326 L136 358 Q136 376 154 376 L186 376" {b}/>')
    d.append(f'<path d="M326 376 L358 376 Q376 376 376 358 L376 326" {b}/>')
    for y in (196, 256, 316):
        for x in (196, 256, 316):
            if x == 256 and y == 256:
                continue
            d.append(f'<circle cx="{x}" cy="{y}" r="14" fill="#C7CED9"/>')
    d.append('<circle cx="256" cy="256" r="36" fill="#4CC2FF" opacity="0.16"/>')
    d.append('<circle cx="256" cy="256" r="27" fill="none" stroke="#4CC2FF" stroke-width="7"/>')
    d.append('<circle cx="256" cy="256" r="14" fill="#2AA4EF"/>')
    return svg("".join(d))


# 04 ---------------------------------------------------------------- Annotation pin
def logo_04():
    d = [BASE_DEFS, badge_bg(), header_squares()]
    d.append(grid(["mmmmm", "mmm  ", "mwm  ", "www  "]))
    pin = "M348 432 C342 408 276 356 276 306 A72 72 0 1 1 420 306 C420 356 354 408 348 432 Z"
    d.append(f'<path d="{pin}" fill="url(#blue)" filter="url(#drop)"/>')
    d.append(
        '<path d="M322 307 L342 327 L378 285" fill="none" stroke="#FFFFFF" '
        'stroke-width="16" stroke-linecap="round" stroke-linejoin="round"/>'
    )
    return svg("".join(d))


# 05 ---------------------------------------------------------------- Folded PDF sheet
def logo_05():
    d = [BASE_DEFS]
    body = "M56 160 Q56 56 160 56 L352 56 L456 160 L456 400 Q456 456 400 456 L112 456 Q56 456 56 400 Z"
    d.append(f'<path d="{body}" fill="url(#bg)"/>')
    d.append('<path d="M352 56 L456 160 L352 160 Z" fill="url(#blue)"/>')
    d.append('<path d="M352 160 L456 160" stroke="#FFFFFF" stroke-opacity="0.35" stroke-width="3"/>')
    d.append(header_squares())
    d.append(grid(["mmmmm", "mwmwb", "wwwwb"], rows=[236, 298, 360]))
    return svg("".join(d))


# 06 ---------------------------------------------------------------- Layered dock panes
def logo_06():
    defs = (
        '<defs>'
        '<linearGradient id="bg" x1="0" y1="0" x2="0" y2="1">'
        '<stop offset="0" stop-color="#282D36"/><stop offset="1" stop-color="#191C22"/></linearGradient>'
        '<linearGradient id="blue" x1="0" y1="0" x2="1" y2="1">'
        '<stop offset="0" stop-color="#66CFFF"/><stop offset="1" stop-color="#2AA4EF"/></linearGradient>'
        '<filter id="sh1" x="-30%" y="-30%" width="160%" height="170%">'
        '<feDropShadow dx="0" dy="16" stdDeviation="16" flood-color="#0B1220" flood-opacity="0.32"/></filter>'
        '<filter id="sh2" x="-30%" y="-30%" width="160%" height="170%">'
        '<feDropShadow dx="0" dy="14" stdDeviation="14" flood-color="#0B1220" flood-opacity="0.26"/></filter>'
        '</defs>'
    )
    d = [defs]
    # back dark pane (dots placed so the front pane never clips them)
    d.append('<rect x="64" y="88" width="300" height="308" rx="60" fill="url(#bg)" filter="url(#sh1)"/>')
    d.append('<rect x="65" y="89" width="298" height="306" rx="59" fill="none" stroke="#FFFFFF" stroke-opacity="0.07" stroke-width="2"/>')
    d.append('<rect x="100" y="124" width="24" height="24" rx="7" fill="url(#blue)"/>')
    d.append('<rect x="132" y="124" width="24" height="24" rx="7" fill="#8E97A6"/>')
    for ri, y in enumerate([187, 237, 287, 337]):
        for ci, x in enumerate([118, 172, 226, 280]):
            if ri > 0 and ci > 1:
                continue
            if ri == 0:
                c = BLUE if ci == 3 else MUTED
            elif ri == 1:
                c = MUTED
            elif ri == 2:
                c = LIGHT if ci == 1 else MUTED
            else:
                c = LIGHT
            d.append(f'<circle cx="{x}" cy="{y}" r="17" fill="{c}"/>')
    # front white pane
    d.append('<rect x="192" y="204" width="264" height="252" rx="52" fill="#FFFFFF" filter="url(#sh2)"/>')
    d.append('<rect x="193" y="205" width="262" height="250" rx="51" fill="none" stroke="#DCE3EC" stroke-width="2"/>')
    d.append('<rect x="224" y="236" width="22" height="22" rx="6" fill="url(#blue)"/>')
    d.append('<rect x="254" y="236" width="22" height="22" rx="6" fill="#C3CBD8"/>')
    d.append('<rect x="284" y="236" width="22" height="22" rx="6" fill="#DCE2EB"/>')
    for ri, y in enumerate([307, 359, 411]):
        for ci, x in enumerate([268, 324, 380]):
            c = "#D4DBE6"
            if (ri, ci) in ((1, 2), (2, 1), (2, 2)):
                c = BLUE
            d.append(f'<circle cx="{x}" cy="{y}" r="17" fill="{c}"/>')
    return svg("".join(d))


# 07 ---------------------------------------------------------------- Pulse scan
def logo_07():
    d = [BASE_DEFS, badge_bg(), header_squares()]
    d.append(
        '<defs><linearGradient id="beam" x1="0" y1="0" x2="1" y2="0">'
        '<stop offset="0" stop-color="#4CC2FF" stop-opacity="0"/>'
        '<stop offset="0.5" stop-color="#4CC2FF" stop-opacity="0.9"/>'
        '<stop offset="1" stop-color="#4CC2FF" stop-opacity="0"/>'
        '</linearGradient></defs>'
    )
    d.append('<rect x="88" y="281" width="336" height="4" rx="2" fill="url(#beam)"/>')
    pat = ["mmmmm", "mmmmb", "dscwb", "wwhgb"]
    # custom palette via COLOR overrides
    COLOR.update({"h": "#B7DFF7", "g": "#6FCBFF"})
    d.append(grid(pat))
    return svg("".join(d))


# 08 ---------------------------------------------------------------- Pixel letter "a"
def logo_08():
    d = [BASE_DEFS, badge_bg()]
    cols = [140, 198, 256, 314, 372]
    pat = [".XXX.", "....B", ".XXXX", "X...X", ".XXXX"]
    for ri, row in enumerate(pat):
        for ci, ch in enumerate(row):
            if ch == ".":
                continue
            c = "url(#blue)" if ch == "B" else LIGHT
            if ch == "B":
                d.append(f'<circle cx="{cols[ci]}" cy="{cols[ri]}" r="23" fill="{BLUE}" opacity="0.55" filter="url(#soft)"/>')
            d.append(f'<circle cx="{cols[ci]}" cy="{cols[ri]}" r="23" fill="{c}"/>')
    return svg("".join(d))


# 09 ---------------------------------------------------------------- Two-tone staircase
def logo_09():
    defs = (
        '<defs>'
        '<linearGradient id="bg" x1="0" y1="0" x2="0" y2="1">'
        '<stop offset="0" stop-color="#282D36"/><stop offset="1" stop-color="#191C22"/></linearGradient>'
        '<linearGradient id="blue" x1="0" y1="0" x2="1" y2="1">'
        '<stop offset="0" stop-color="#66CFFF"/><stop offset="1" stop-color="#2AA4EF"/></linearGradient>'
        '<linearGradient id="blue2" x1="1" y1="0" x2="0" y2="1">'
        '<stop offset="0" stop-color="#69D1FF"/><stop offset="1" stop-color="#249DEB"/></linearGradient>'
        '<clipPath id="badge"><rect x="56" y="56" width="400" height="400" rx="104"/></clipPath>'
        '</defs>'
    )
    d = [defs, '<g clip-path="url(#badge)">']
    d.append('<rect x="56" y="56" width="400" height="400" fill="url(#bg)"/>')
    d.append(
        '<path d="M456 56 L456 456 L163 456 L163 345 L225 345 L225 283 L287 283 '
        'L287 221 L349 221 L349 56 Z" fill="url(#blue2)"/>'
    )
    d.append(header_squares(second="#A8B1BF", third="#8791A0"))
    navy = "#14364F"
    for ri, row in enumerate(["mmmm", "mmw ", "mw  ", "w   "]):
        for ci, ch in enumerate(row):
            if ch == " ":
                continue
            d.append(f'<circle cx="{COLS[ci]}" cy="{ROWS[ri]}" r="20" fill="{COLOR[ch]}"/>')
    for ri, row in enumerate(["    n", "   nn", "  nnn", " nnnn"]):
        for ci, ch in enumerate(row):
            if ch == "n":
                d.append(f'<circle cx="{COLS[ci]}" cy="{ROWS[ri]}" r="20" fill="{navy}"/>')
    d.append("</g>")
    return svg("".join(d))


# 10 ---------------------------------------------------------------- Icon + wordmark lockup
def logo_10():
    d = [BASE_DEFS]
    d.append('<g transform="translate(31 106) scale(0.586)">')
    d.append(badge_bg() + header_squares() + grid(["mmmmm", "mmmmb", "mwmwb", "wwwwb"]))
    d.append("</g>")
    d.append(
        '<text x="346" y="286" font-family="\'Segoe UI\', \'Inter\', \'Helvetica Neue\', Arial, sans-serif" '
        'font-size="150" font-weight="700" letter-spacing="1" fill="#1F2228">aCRF</text>'
    )
    d.append('<rect x="352" y="316" width="86" height="10" rx="5" fill="url(#blue)"/>')
    d.append(
        '<text x="352" y="386" font-family="\'Microsoft YaHei\', \'PingFang SC\', \'Segoe UI\', sans-serif" '
        'font-size="36" letter-spacing="1" fill="#667085">注释工作台 · Annotation Workbench</text>'
    )
    return svg("".join(d), w=1024, h=512, vb="0 0 1024 512")


LOGOS = [
    ("logo-01-matrix.svg", "01", "矩阵 Matrix", "最贴近参考图的精修版：深色圆角底板 + 5×4 点阵，右列为蓝色高亮、底部两行白色“已注释”数据点，左上角三枚表头小方块。", logo_01),
    ("logo-02-form.svg", "02", "表单页 Form", "把点阵换成 CRF 表单：浅色页面上三枚表头方块、四行字段条，其中一行被蓝色高亮，右侧挂一枚带对勾的蓝色注释标签。", logo_02),
    ("logo-03-focus.svg", "03", "取景框 Focus", "浅色版方案：白底深描边圆角方块，四角取景括号框住 3×3 点阵，中心点用蓝色聚焦环点亮，表达“定位并注释字段”。", logo_03),
    ("logo-04-pin.svg", "04", "注释标记 Pin", "点阵保留在左侧，右下角嵌入一枚蓝色定位针 + 白色对勾，替代原本的蓝色列，语义更直白：给数据打上注释。", logo_04),
    ("logo-05-fold.svg", "05", "PDF 折页 Fold", "圆角方块化作折角文档，右上折角用蓝色渐变点亮，内部三行点阵延续“蓝色右列 + 白色数据行”的配色。", logo_05),
    ("logo-06-panes.svg", "06", "停靠双栏 Panes", "深色与浅色两块圆角面板错位叠放，对应停靠/浮动双面板工作区；点阵分别以暗色和蓝色呈现，无外底板，更轻快。", logo_06),
    ("logo-07-pulse.svg", "07", "扫描脉冲 Pulse", "在点阵基础上加入横向蓝色扫描光束与发光效果，下两行由白渐变到蓝，像正在逐行扫描并点亮注释。", logo_07),
    ("logo-08-letter.svg", "08", "点阵字母 a", "用 5×5 圆点拼出小写字母 a，作为 aCRF 的字母标；右上一点为蓝色，寓意被注释激活的数据点。", logo_08),
    ("logo-09-split.svg", "09", "双色阶梯 Split", "圆角方块被 45° 阶梯斜切为深/蓝两域，白色数据点沿阶梯排成对角线，蓝色域内为深色点，对比强烈，适合做 App 图标。", logo_09),
    ("logo-10-lockup.svg", "10", "横版字标 Lockup", "主标横排：01 号图形 + 粗体 aCRF 字标、蓝色下划线与“注释工作台 · Annotation Workbench”副标，用于启动页、关于页与文档抬头。", logo_10),
]


def main():
    entries = []
    for fname, num, title, desc, fn in LOGOS:
        code = fn()
        path = os.path.join(OUT, fname)
        with open(path, "w", encoding="utf-8", newline="\n") as f:
            f.write(code)
        b64 = base64.b64encode(code.encode("utf-8")).decode("ascii")
        entries.append((num, title, desc, b64, fname))

    cards = []
    adopted = ""
    for num, title, desc, b64, fname in entries:
        if num == "09":
            adopted = " adopted"
        src = f"data:image/svg+xml;base64,{b64}"
        wide = "wide" if num == "10" else ""
        badge = '<span class="badge-new">已采用</span>' if num == "09" else ""
        cards.append(
            f'''<article class="card{adopted}">
  <div class="stage {wide}"><img src="{src}" alt="{title}"/></div>
  <div class="row">
    <span class="chip light"><img src="{src}" alt=""/></span>
    <span class="chip dark"><img src="{src}" alt=""/></span>
    <span class="file">{fname}</span>
  </div>
  <h2><b>{num}</b>{title}{badge}</h2>
  <p>{desc}</p>
</article>'''
        )

    page = f'''<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8"/>
<meta name="viewport" content="width=device-width, initial-scale=1"/>
<title>aCRF · 注释工作台 — Logo 方案 10 选</title>
<style>
  * {{ box-sizing: border-box; }}
  body {{ margin: 0; background: #F2F4F0; color: #1F2228;
         font-family: "Microsoft YaHei", "Segoe UI", "PingFang SC", sans-serif; }}
  .wrap {{ max-width: 1240px; margin: 0 auto; padding: 44px 28px 56px; }}
  header {{ display: flex; align-items: flex-end; justify-content: space-between; gap: 24px; flex-wrap: wrap; margin-bottom: 26px; }}
  header h1 {{ margin: 0; font-size: 30px; letter-spacing: .5px; }}
  header h1 em {{ font-style: normal; color: #2AA4EF; }}
  header p {{ margin: 8px 0 0; color: #5B6573; font-size: 14px; }}
  .ref {{ display: flex; align-items: center; gap: 12px; background: #fff; border: 1px solid #E4E8E2;
          border-radius: 16px; padding: 10px 16px 10px 10px; }}
  .ref img {{ width: 56px; height: 52px; image-rendering: auto; }}
  .ref span {{ font-size: 12px; color: #667085; line-height: 1.5; }}
  .ref b {{ display: block; color: #1F2228; font-size: 13px; }}
  .grid {{ display: grid; grid-template-columns: repeat(auto-fill, minmax(360px, 1fr)); gap: 20px; }}
  .card {{ background: #fff; border: 1px solid #E6EAE4; border-radius: 20px; padding: 18px 18px 20px;
           box-shadow: 0 1px 2px rgba(16,24,40,.04); }}
  .card.adopted {{ border-color: #7FD2FF; box-shadow: 0 0 0 3px rgba(76,194,255,.16); }}
  .badge-new {{ font-size: 11px; font-weight: 600; color: #fff; background: #2AA4EF; border-radius: 6px;
              padding: 2px 7px; letter-spacing: .5px; }}
  .stage {{ height: 208px; border-radius: 14px; background: #F2F4F0; display: flex; align-items: center;
            justify-content: center; }}
  .stage.wide {{ background: #F7F8F6; }}
  .stage img {{ width: 164px; height: 164px; }}
  .stage.wide img {{ width: 320px; height: 160px; }}
  .row {{ display: flex; align-items: center; gap: 8px; margin: 14px 0 12px; }}
  .chip {{ display: inline-flex; align-items: center; justify-content: center; border-radius: 9px; }}
  .chip.light {{ width: 44px; height: 44px; background: #F2F4F0; border: 1px solid #E6EAE4; }}
  .chip.dark {{ width: 44px; height: 44px; background: #14171C; }}
  .chip img {{ width: 30px; height: 30px; }}
  .chip.dark img {{ width: 32px; height: 32px; }}
  .file {{ margin-left: auto; font-family: Consolas, "SF Mono", monospace; font-size: 11px; color: #98A2B3; }}
  h2 {{ margin: 0 0 6px; font-size: 15.5px; display: flex; align-items: center; gap: 8px; }}
  h2 b {{ font-size: 12px; font-weight: 600; color: #2AA4EF; background: rgba(76,194,255,.14);
          border-radius: 6px; padding: 2px 6px; letter-spacing: .5px; }}
  p {{ margin: 0; font-size: 12.5px; line-height: 1.65; color: #5B6573; }}
</style>
</head>
<body>
<div class="wrap">
  <header>
    <div>
      <h1>aCRF <em>·</em> 注释工作台 — Logo 方案 10 选</h1>
      <p>母题：点阵矩阵 + 蓝色注释点 + 深色圆角方块 · 全部为可无限缩放的矢量 SVG</p>
    </div>
    <div class="ref">
      <img src="data:image/png;base64,{REF_B64}" alt="reference"/>
      <span><b>参考原图</b>深色圆角方块 / 5×4 点阵<br/>右列蓝色 · 底部白色数据点</span>
    </div>
  </header>
  <div class="grid">
    {"".join(cards)}
  </div>
</div>
</body>
</html>
'''
    with open(os.path.join(OUT, "index.html"), "w", encoding="utf-8", newline="\n") as f:
        f.write(page)
    print("generated", len(entries), "logos ->", OUT)


REF_PATH = r"C:/Users/zhi/AppData/Local/Temp/opencode-drag/b3ca9d34ca035006/pasted-image-1.png"
REF_B64 = base64.b64encode(open(REF_PATH, "rb").read()).decode("ascii")

if __name__ == "__main__":
    main()
