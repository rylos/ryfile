#!/usr/bin/env python3
"""Builds assets/ryfile-icons.ttf: the glyphs of eza's tables (assets/eza.json) and
the ones ryfile's own chrome uses (every \\u{...} in src/*.rs), cut from the Symbols
Nerd Font (MIT).

    tools/gen-icons.py [/usr/share/fonts/TTF/SymbolsNerdFont-Regular.ttf]
"""
import json, re, subprocess, sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
font = sys.argv[1] if len(sys.argv) > 1 else "/usr/share/fonts/TTF/SymbolsNerdFont-Regular.ttf"
cps = set()
tables = json.loads((ROOT / "assets/eza.json").read_text())
for key in ("icons", "dirs", "names", "exts"):
    for g in tables[key].values():
        cps.update(ord(c) for c in g)
for src in (ROOT / "src").rglob("*.rs"):
    for m in re.finditer(r"\\u\{([0-9a-fA-F]{4,6})\}", src.read_text()):
        cp = int(m.group(1), 16)
        if cp >= 0xE000:
            cps.add(cp)
uni = ",".join(f"U+{c:04X}" for c in sorted(cps))
subprocess.run(["pyftsubset", font, f"--unicodes={uni}", f"--output-file={ROOT / 'assets/ryfile-icons.ttf'}", "--no-hinting", "--desubroutinize", "--layout-features=*"], check=True)
print(len(cps), "glyphs")
