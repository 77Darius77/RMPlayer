#!/usr/bin/env bash
# verif-rendu-yuv.sh — la conversion couleur par le GPU (rendu YUV, `src/rendu_yuv.rs`) doit
# afficher la même image que la conversion RGBA par le CPU, et ne s'appliquer que là où elle est
# permise (aucun filtre CPU, aucun redimensionnement CPU, 8 bits 4:2:0).
#
# Principe : des mires fixes (dégradés R/V, bleu ondulé) encodées dans plusieurs matrices et
# plages ; chaque cas est joué deux fois, `video.rendu_yuv` actif puis inactif, et l'on compare
# le centre de la VRAIE fenêtre (x11grab). Le journal dit quel chemin a servi (« Chemin
# d'affichage : … GPU (YUV) / CPU (RGBA) »).
#
# Contrôles :
#   0. le convertisseur OpenGL est prêt (sinon le banc s'arrête : rien à vérifier) ;
#   1-3. YUV420P (décodage logiciel) en BT.709 limitée, BT.601 limitée, BT.709 complète (YUVJ420P) : chemin
#        YUV quand le réglage est actif, RGBA quand il est coupé, écart moyen < 2/255 ;
#   4. NV12 (décodage VA-API rapatrié) : même chose (ignoré si VA-API est absent) ;
#   5. bascule en cours de lecture : miroir (filtre CPU) → chemin RGBA et image retournée (le
#      filtre n'est jamais perdu) ; miroir retiré → chemin YUV et image d'origine ;
#   6. fenêtre réduite sous la taille de la vidéo : réduction CPU → chemin RGBA ; fenêtre rendue →
#      chemin YUV et même image qu'avant ;
#   7. saut en pause (MPRIS) sur une teinte tournante : l'image affichée suit le saut ;
#   8. capture (touche S) : même fichier, à 2/255 près, que celle du chemin RGBA.
#
# Usage : tools/verif-rendu-yuv.sh [écran]      (défaut : :99)
set -u
cd /media/blaise/LINUX_DATA/lecteur-linux
DISP="${1:-:99}"
BASE=/tmp/kp-rendu-yuv
KP=./target/release/rmplayer
export PATH=$HOME/.cargo/bin:$PATH
export LD_LIBRARY_PATH=/opt/ffmpeg-7.1/lib
export XDG_RUNTIME_DIR=/run/user/1000
export RUST_LOG=rmplayer=info

PASS=0; FAIL=0
ok() { echo "  ✔ $1"; PASS=$((PASS+1)); }
ko() { echo "  ✗ ÉCHEC : $1"; FAIL=$((FAIL+1)); }
info() { echo "  · $1"; }
for outil in xdotool python3 ffmpeg gdbus; do
    command -v "$outil" >/dev/null || { echo "outil manquant : $outil — banc non exécutable ici"; exit 2; }
done
[ -x "$KP" ] || { echo "binaire absent : compilez d'abord (cargo build --release)"; exit 2; }
export DISPLAY="$DISP"
xdpyinfo >/dev/null 2>&1 || { echo "écran $DISP indisponible — banc non exécutable ici"; exit 2; }
if [ -z "${DBUS_SESSION_BUS_ADDRESS:-}" ] && [ -S "$XDG_RUNTIME_DIR/bus" ]; then
    export DBUS_SESSION_BUS_ADDRESS="unix:path=$XDG_RUNTIME_DIR/bus"
fi

rm -rf "$BASE"; mkdir -p "$BASE/conf/rmplayer" "$BASE/cache" "$BASE/caps"
export XDG_CONFIG_HOME="$BASE/conf" XDG_CACHE_HOME="$BASE/cache"
CONF="$XDG_CONFIG_HOME/rmplayer/config.json"

arreter() {
    for pid in $(pgrep -x rmplayer 2>/dev/null); do
        aff=$(tr '\0' '\n' < "/proc/$pid/environ" 2>/dev/null | sed -n 's/^DISPLAY=//p')
        [ "$aff" = "$DISP" ] && kill "$pid" 2>/dev/null
    done
    sleep 0.5
}
trap arreter EXIT
arreter

FF="env -u LD_LIBRARY_PATH ffmpeg -hide_banner -loglevel error"
# mire <nom> <matrice> <plage> : 640×360, fixe, profil High (décodable par VA-API).
mire() {
    $FF -f lavfi -i "color=c=black:s=640x360:r=10:d=40,format=rgb24,geq=r='X*255/W':g='Y*255/H':b='128+90*sin(X/23)'" \
        -vf "scale=out_color_matrix=$2:out_range=$3,format=yuv420p" \
        -c:v libx264 -preset ultrafast -profile:v high -crf 6 -g 10 \
        -colorspace "$( [ "$2" = bt601 ] && echo smpte170m || echo "$2")" -color_range "$3" -y "$BASE/$1.mp4"
}
mire m709l bt709 tv
mire m601l bt601 tv
mire m709f bt709 pc
# Teinte tournante : 12° par seconde.
$FF -f lavfi -i "color=c=red:s=640x360:r=10:d=80,hue=h=t*12" -c:v libx264 -preset ultrafast -g 10 -y "$BASE/teinte.mp4"

# config <rendu_yuv> <matériel> : configuration d'une séance (fenêtre 1280×720 en 0,0).
config() {
    python3 - "$CONF" "$1" "$2" "$BASE/caps" <<'PY'
import json, sys
json.dump({"video": {"hardware_decoding": sys.argv[3] == "1", "rendu_yuv": sys.argv[2] == "1"},
           "audio": {"device": ""}, "subtitles": {"auto_load": False},
           "interface": {"show_osd": False, "screenshots_dir": sys.argv[4], "capture_native": False,
                         "window_pos": [0.0, 0.0], "window_size": [1280.0, 720.0], "window_maximized": False},
           "playback": {"resume": False}, "playlist": []}, open(sys.argv[1], "w"), indent=2)
PY
}
mpris() { gdbus call --session --dest org.mpris.MediaPlayer2.rmplayer --object-path /org/mpris/MediaPlayer2 "$@" 2>/dev/null; }
# lance <clip> <journal>
lance() {
    arreter
    "$KP" "$BASE/$1" >"$BASE/$2.log" 2>&1 &
    K_PID=$!
    sleep 4.5
    ID=$(xdotool search --pid "$K_PID" --name RMPlayer 2>/dev/null | tail -1)
    xdotool windowmove "$ID" 0 0 2>/dev/null; xdotool windowfocus "$ID" 2>/dev/null; sleep 0.3
    PISTE=$(mpris --method org.freedesktop.DBus.Properties.Get org.mpris.MediaPlayer2.Player Metadata \
        | sed -n "s/.*trackid[^']*objectpath '\([^']*\)'.*/\1/p" | head -1)
}
fin() { kill "$K_PID" 2>/dev/null; wait "$K_PID" 2>/dev/null; sleep 0.3; }
pause() { mpris --method org.mpris.MediaPlayer2.Player.Pause >/dev/null; sleep 0.8; }
lecture() { mpris --method org.mpris.MediaPlayer2.Player.Play >/dev/null; sleep 0.5; }
vers() { mpris --method org.mpris.MediaPlayer2.Player.SetPosition "${PISTE:-/org/rmplayer/track/0}" "$(( $1 * 1000000 ))" >/dev/null; sleep 1.6; }
capture() { xdotool mousemove 1279 400 2>/dev/null; sleep 0.4
    ffmpeg -hide_banner -loglevel error -f x11grab -video_size 1280x720 -i "$DISP+0,0" -frames:v 1 -y "$BASE/$1.png"; }
# chemin <journal> : dernier chemin d'affichage journalisé (YUV420P / NV12 / RGBA / ?)
chemin() {
    sed 's/\x1b\[[0-9;]*m//g' "$BASE/$1.log" | grep "Chemin d'affichage" | tail -1 \
        | sed -n 's/.*GPU (YUV).*AV_PIX_FMT_\([A-Z0-9]*\).*/\1/p; s/.*CPU (RGBA).*/RGBA/p' | head -1
}
nb_chemin() { sed 's/\x1b\[[0-9;]*m//g' "$BASE/$1.log" | grep -c "Chemin d'affichage.*$2"; }
# ecart <a> <b> [miroir] : écart moyen RVB du centre de la fenêtre (x 320-960, y 180-540)
ecart() { python3 - "$BASE/$1.png" "$BASE/$2.png" "${3:-}" <<'PY'
import sys
import numpy as np
from PIL import Image
a = np.asarray(Image.open(sys.argv[1]).convert("RGB"), dtype=float)[180:540, 320:960]
b = np.asarray(Image.open(sys.argv[2]).convert("RGB"), dtype=float)[180:540, 320:960]
if sys.argv[3] == "miroir":
    b = b[:, ::-1]
print("%.2f" % float(abs(a - b).mean()))
PY
}
teinte() { python3 - "$BASE/$1.png" <<'PY'
import colorsys, sys
from PIL import Image
r, g, b = Image.open(sys.argv[1]).convert("RGB").getpixel((640, 360))
print(int(colorsys.rgb_to_hsv(r / 255, g / 255, b / 255)[0] * 360))
PY
}
sous() { python3 -c "import sys; sys.exit(0 if float('$1') < float('$2') else 1)"; }
# seance <clip> <rendu_yuv> <matériel> <nom> : lecture, pause, capture de l'écran
seance() { config "$2" "$3"; lance "$1" "$4"; pause; capture "$4"; fin; }

echo "=== 0. Convertisseur OpenGL ==="
seance m709l.mp4 1 0 m709l-yuv
if sed 's/\x1b\[[0-9;]*m//g' "$BASE/m709l-yuv.log" | grep -q "convertisseur OpenGL prêt"; then
    ok "convertisseur prêt ($(sed 's/\x1b\[[0-9;]*m//g' "$BASE/m709l-yuv.log" | grep -o 'prêt ([A-Za-z0-9]*)' | head -1))"
else
    ko "convertisseur absent : $(sed 's/\x1b\[[0-9;]*m//g' "$BASE/m709l-yuv.log" | grep -i 'rendu yuv' | head -1 | cut -c1-160)"
    echo; echo "=== Bilan : $PASS réussite(s), $FAIL échec(s) ==="; exit 1
fi

n=1
for cas in "m709l:BT.709 limitée" "m601l:BT.601 limitée" "m709f:BT.709 complète"; do
    clip="${cas%%:*}"; nom="${cas#*:}"
    echo "=== $n. YUV420P, $nom ==="
    [ -f "$BASE/$clip-yuv.png" ] || seance "$clip.mp4" 1 0 "$clip-yuv"
    seance "$clip.mp4" 0 0 "$clip-rgba"
    cy=$(chemin "$clip-yuv"); cr=$(chemin "$clip-rgba"); e=$(ecart "$clip-yuv" "$clip-rgba")
    echo "    chemins : réglage actif $cy, coupé $cr ; écart moyen $e/255"
    if { [ "$cy" = YUV420P ] || [ "$cy" = YUVJ420P ]; } && [ "$cr" = RGBA ] && sous "$e" 2; then
        ok "$nom : chemin YUV si actif, RGBA si coupé, même image (écart $e)"
    else
        ko "$nom : chemins $cy / $cr, écart $e"
    fi
    n=$((n+1))
done

echo "=== 4. NV12 (VA-API) ==="
seance m709l.mp4 1 1 nv12-yuv
seance m709l.mp4 0 1 nv12-rgba
cy=$(chemin nv12-yuv); cr=$(chemin nv12-rgba); e=$(ecart nv12-yuv nv12-rgba)
echo "    chemins : réglage actif $cy, coupé $cr ; écart moyen $e/255"
if [ "$cy" = NV12 ] && [ "$cr" = RGBA ] && sous "$e" 2; then
    ok "NV12 : chemin YUV si actif, RGBA si coupé, même image (écart $e)"
elif [ "$cy" = YUV420P ]; then
    info "VA-API indisponible ici (décodage logiciel) — contrôle NV12 ignoré"
else
    ko "NV12 : chemins $cy / $cr, écart $e"
fi

echo "=== 5. Bascule en cours de lecture (miroir = filtre CPU) ==="
config 1 0; lance m709l.mp4 bascule
pause; capture b-avant
xdotool key --window "$ID" ctrl+h 2>/dev/null; sleep 0.3; lecture; sleep 1; pause; capture b-miroir
c_miroir=$(chemin bascule)
xdotool key --window "$ID" ctrl+h 2>/dev/null; sleep 0.3; lecture; sleep 1; pause; capture b-apres
c_apres=$(chemin bascule); fin
e_m=$(ecart b-avant b-miroir miroir); e_a=$(ecart b-avant b-apres); n_yuv=$(nb_chemin bascule "GPU (YUV)")
echo "    miroir : chemin $c_miroir, écart au miroir de l'original $e_m ; retiré : chemin $c_apres ($n_yuv passages en YUV), écart $e_a"
if [ "$c_miroir" != "" ] && [ "$n_yuv" -ge 2 ] && [ "$c_apres" = YUV420P ] && sous "$e_m" 3 && sous "$e_a" 2; then
    ok "le filtre CPU fait passer en RGBA (image retournée), son retrait ramène le YUV (même image)"
else
    ko "bascule : miroir $c_miroir (écart $e_m), après $c_apres (écart $e_a, $n_yuv YUV)"
fi

echo "=== 6. Taille de la fenêtre ==="
config 1 0; lance m709l.mp4 taille
pause; capture t-avant; lecture
xdotool windowsize "$ID" 480 300 2>/dev/null; sleep 1.5
c_petit=$(chemin taille)
xdotool windowsize "$ID" 1280 720 2>/dev/null; sleep 1.5; pause; capture t-apres
c_grand=$(chemin taille); fin
e=$(ecart t-avant t-apres)
echo "    fenêtre 480×300 : chemin $c_petit ; rendue à 1280×720 : chemin $c_grand, écart $e"
if [ "$c_petit" = RGBA ] && [ "$c_grand" = YUV420P ] && sous "$e" 2; then
    ok "réduction CPU en RGBA, retour au YUV à la taille d'origine (même image)"
else
    ko "taille : petit $c_petit, grand $c_grand, écart $e"
fi

echo "=== 7. Saut en pause ==="
config 1 0; lance teinte.mp4 saut
pause; vers 40; capture s40; h40=$(teinte s40)
vers 20; capture s20; h20=$(teinte s20); c=$(chemin saut); fin
d40=$(python3 -c "print(abs(($h40 - 120 + 180) % 360 - 180))"); d20=$(python3 -c "print(abs(($h20 - 240 + 180) % 360 - 180))")
echo "    chemin $c ; à 40 s teinte $h40° (attendu 120), à 20 s $h20° (attendu 240)"
if [ "$c" = YUV420P ] && [ "$d40" -le 25 ] && [ "$d20" -le 25 ]; then
    ok "en pause, l'image YUV suit les sauts"
else
    ko "saut en pause : chemin $c, teintes $h40 / $h20"
fi

echo "=== 8. Capture de l'image affichée ==="
capture_s() {  # capture_s <rendu_yuv> <nom>
    rm -rf "$BASE/caps"; mkdir -p "$BASE/caps"
    config "$1" 0; lance m709l.mp4 "$2"; pause
    xdotool key --window "$ID" s 2>/dev/null; sleep 1.5; fin
    F=$(find "$BASE/caps" -type f | head -1); [ -n "$F" ] && mv "$F" "$BASE/$2.png"
}
capture_s 1 cap-yuv; capture_s 0 cap-rgba
if [ -s "$BASE/cap-yuv.png" ] && [ -s "$BASE/cap-rgba.png" ]; then
    r=$(python3 - "$BASE/cap-yuv.png" "$BASE/cap-rgba.png" <<'PY'
import sys
import numpy as np
from PIL import Image
a = np.asarray(Image.open(sys.argv[1]).convert("RGB"), dtype=float)
b = np.asarray(Image.open(sys.argv[2]).convert("RGB"), dtype=float)
print("%dx%d %dx%d %.2f" % (a.shape[1], a.shape[0], b.shape[1], b.shape[0], abs(a - b).mean() if a.shape == b.shape else 999))
PY
)
    set -- $r
    echo "    capture YUV $1, capture RGBA $2, écart moyen $3 ($(chemin cap-yuv))"
    if [ "$1" = 640x360 ] && [ "$1" = "$2" ] && [ "$(chemin cap-yuv)" = YUV420P ] && sous "$3" 2; then
        ok "la capture relue sur le GPU est celle du chemin RGBA (écart $3)"
    else
        ko "capture : $r"
    fi
else
    ko "capture absente (YUV : $(ls "$BASE/cap-yuv.png" 2>/dev/null), RGBA : $(ls "$BASE/cap-rgba.png" 2>/dev/null))"
fi

echo
echo "=== Bilan : $PASS réussite(s), $FAIL échec(s) ==="
[ "$FAIL" -eq 0 ]
