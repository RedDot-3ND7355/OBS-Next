#!/usr/bin/env python3
"""Assemble the v33 keyboard & mouse overlays from templates + shared source. Output: v33/overlaykbm.html, v33/overlaykbm3d.html"""
import os
H = os.path.dirname(os.path.abspath(__file__))
rd = lambda n: open(os.path.join(H, n), encoding="utf-8").read()
o3 = open(os.path.join(H, "..", "overlay3d.html"), encoding="utf-8").read().split("\n")
i0 = next(i for i, l in enumerate(o3) if l.startswith("let THREE;")); i1 = next(i for i, l in enumerate(o3) if l.startswith("const camera=new THREE.PerspectiveCamera"))
h0 = next(i for i, l in enumerate(o3) if "geometry helpers" in l); h1 = next(i for i, l in enumerate(o3) if l.startswith("const mat=(o)=>"))
subs = {"/*@@3DENV@@*/": "\n".join(o3[i0:i1 + 1]), "/*@@3DHELP@@*/": "\n".join(o3[h0:h1 + 1]), "/*@@BASECSS@@*/": rd("base.css").rstrip("\n"), "/*@@KBSRC@@*/": rd("kbsrc.js").rstrip("\n"), "/*@@PBPOP@@*/": rd("pbpop.html").rstrip("\n")}
for tpl, out in (("overlaykbm.tpl.html", "overlaykbm.html"), ("overlaykbm3d.tpl.html", "overlaykbm3d.html")):
    p = os.path.join(H, tpl)
    if not os.path.exists(p): continue
    s = rd(tpl)
    for k, v in subs.items(): s = s.replace(k, v)
    assert "@@" not in s, tpl
    open(os.path.join(H, out), "w", encoding="utf-8").write(s)
    print("wrote", out, len(s))
