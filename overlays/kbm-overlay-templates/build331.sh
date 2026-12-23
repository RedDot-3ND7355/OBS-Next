#!/bin/bash
# v33.1 build: live v33 (sha e91bb92b7f) -> aim-trainer.v33.1.html, new KBM overlays, server with the companion download route,
# companion exe (Go, cross-compiled for Windows), and /workspace/deploy-v33.1. Does not deploy.
set -e
cd "$(dirname "$0")/.."
python3 v33_1/gen33.py
python3 v33_1/patch331.py /workspace/aimtrainer/aim-trainer.v33.html /workspace/aimtrainer/aim-trainer.v33.1.html
python3 v33_1/patch331.py /workspace/aimtrainer/aim-trainer.v33.1.html /tmp/v331-twice.html
cmp -s /tmp/v331-twice.html aim-trainer.v33.1.html && echo "patch331 idempotent ok"
python3 v33_1/patch331_server.py /workspace/deploy-v33/server.js v33_1/server.v33_1.js
python3 v33_1/patch331_server.py v33_1/server.v33_1.js /tmp/server331-twice.js >/dev/null
cmp -s /tmp/server331-twice.js v33_1/server.v33_1.js && echo "patch331_server idempotent ok"
node --check v33_1/server.v33_1.js
cp v33_1/overlaykbm.html v33_1/overlaykbm3d.html v33_1/companion/web/
(cd v33_1/companion && go vet ./... && go build -o /tmp/comp . && GOOS=windows GOARCH=amd64 CGO_ENABLED=0 go build -trimpath -ldflags "-s -w" -o AimTrainerKbmOverlay.exe .)
D=/workspace/deploy-v33.1
rm -rf "$D"; cp -a /workspace/deploy-v33 "$D"
cp v33_1/server.v33_1.js "$D/server.js"
cp aim-trainer.v33.1.html "$D/aim-trainer.html"
cp v33_1/overlaykbm.html v33_1/overlaykbm3d.html "$D/"
cp v33_1/companion/AimTrainerKbmOverlay.exe "$D/public/"
H=$(sha1sum "$D/aim-trainer.html" | cut -c1-10)
sed -i "s/const VER=\"v3[0-9][^\"]*\"/const VER=\"v33.1-$H\"/" "$D/public/sw.js"
echo "built v33.1 sha1 $H -> $D (not deployed)"
(cd "$D" && sha1sum aim-trainer.html server.js overlaykbm.html overlaykbm3d.html public/sw.js public/AimTrainerKbmOverlay.exe && grep -o 'const VER="[^"]*"' public/sw.js)
