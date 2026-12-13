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
#  10 bits (étape 2, textures R16/RG16, tramage dans le shader), sur un dégradé 10 bits connu
#  (Y de 300 à 500 sur 640 px, soit ~58 niveaux 8 bits : une marche tous les 11 px sans tramage) :
#   9. YUV420P10 (décodage logiciel, FFV1) : chemin YUV 10 bits et tramage du shader quand le
#      réglage est actif, RGBA (étage libplacebo de tramage + swscale) quand il est coupé ; écart
#      moyen à l'écran < 2/255 ;
#  10. P010 (décodage VA-API rapatrié, HEVC Main10) : même chose (ignoré sans VA-API) ;
#  11. tramage actif/inactif (capture native, sans mise à l'échelle) : « Aucun » → peu de sauts ;
#      bruit bleu et ordonné → la part de sauts d'un pixel au suivant est plus que triplée, sans
#      déplacer le niveau moyen (< 0,5) ;
#  12. bascule en cours de lecture : miroir (filtre CPU) → RGBA et image retournée (le tramage de
#      libplacebo revient) ; miroir retiré → chemin 10 bits et même image ;
#  13. capture (touche S) du chemin 10 bits : même taille et écart < 2/255 avec celle du chemin RGBA.
#  14. teinte du chemin RGBA 10 bits (swscale, `SWS_FULL_CHR_H_INT`) : sans tramage, écart moyen
#      < 1/255 avec le shader et niveau moyen à 0,5 près (avant la correction : 96,0 contre 97,63,
#      écart 1,82) ; avec le bruit bleu (libplacebo puis swscale), niveau moyen à 0,5 près.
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

# Dégradé 10 bits : Y = 300 + 200·x/640 (codes 10 bits), chroma neutre. FFV1 (logiciel, sans
# perte) et HEVC Main10 encodé par VA-API (décodé en P010, quasi sans perte : qp 1).
$FF -f lavfi -i "color=c=black:s=640x360:r=10:d=40" \
    -vf "format=yuv420p10le,geq=lum='300+200*X/W':cb=512:cr=512" -c:v ffv1 -level 3 -y "$BASE/deg10.mkv"
$FF -vaapi_device /dev/dri/renderD128 -i "$BASE/deg10.mkv" -vf "format=p010,hwupload" \
    -c:v hevc_vaapi -profile:v main10 -rc_mode CQP -qp 1 -g 10 -y "$BASE/deg10-hevc.mkv" 2>/dev/null

# config <rendu_yuv> <matériel> [tramage] : configuration d'une séance (fenêtre 1280×720 en 0,0).
config() {
    python3 - "$CONF" "$1" "$2" "$BASE/caps" "${3:-BruitBleu}" <<'PY'
import json, sys
json.dump({"video": {"hardware_decoding": sys.argv[3] == "1", "rendu_yuv": sys.argv[2] == "1",
                     "hdr": {"dither": sys.argv[5]}},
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
# tramage <journal> : méthode de tramage du shader au dernier chemin 10 bits (vide sinon)
tramage() {
    sed 's/\x1b\[[0-9;]*m//g' "$BASE/$1.log" | grep "Chemin d'affichage" | tail -1 \
        | sed -n 's/.*par le shader : \([A-Za-zéè ]*\).*/\1/p' | sed 's/ *$//'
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
    ok "convertisseur prêt ($(sed 's/\x1b\[[0-9;]*m//g' "$BASE/m709l-yuv.log" | grep -o 'prêt ([^)]*)' | head -1))"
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

# ---------------------------------------------------------------------------------------------
# 10 bits (étape 2)
if sed 's/\x1b\[[0-9;]*m//g' "$BASE/m709l-yuv.log" | grep -q "prêt (.*8 et 10 bits)"; then
    DIX=1
else
    DIX=0
    info "textures R16 indisponibles dans ce contexte : les contrôles 10 bits vérifient le repli RGBA"
fi
# seance10 <clip> <rendu_yuv> <matériel> <tramage> <nom> : comme `seance`, plus la capture native (S)
seance10() {
    rm -rf "$BASE/caps"; mkdir -p "$BASE/caps"
    config "$2" "$3" "$4"; lance "$1" "$5"; pause; capture "$5"
    xdotool key --window "$ID" s 2>/dev/null; sleep 1.5; fin
    F=$(find "$BASE/caps" -type f | head -1); [ -n "$F" ] && mv "$F" "$BASE/$5-s.png"
}
# sauts <png> : « part de sauts (%) ; niveau moyen » sur le dégradé (lignes 100-260, x 40-600)
sauts() { python3 - "$BASE/$1" <<'PY'
import sys
import numpy as np
from PIL import Image
a = np.asarray(Image.open(sys.argv[1]).convert("L"), dtype=float)[100:260, 40:600]
d = np.abs(np.diff(a, axis=1))
print("%.1f %.2f" % (float((d > 0).mean() * 100.0), float(a.mean())))
PY
}

n=9
for cas in "deg10.mkv:0:YUV420P10LE:YUV420P10 (logiciel)" "deg10-hevc.mkv:1:P010LE:P010 (VA-API)"; do
    IFS=: read -r clip hw attendu nom <<<"$cas"
    echo "=== $n. 10 bits, $nom ==="
    seance10 "$clip" 1 "$hw" BruitBleu "d$n-yuv"
    seance10 "$clip" 0 "$hw" BruitBleu "d$n-rgba"
    cy=$(chemin "d$n-yuv"); cr=$(chemin "d$n-rgba"); t=$(tramage "d$n-yuv"); e=$(ecart "d$n-yuv" "d$n-rgba")
    echo "    chemins : réglage actif $cy (tramage : ${t:-aucun}), coupé $cr ; écart moyen $e/255"
    if [ "$DIX" = 0 ]; then
        if [ "$cy" = RGBA ]; then ok "$nom : repli RGBA sans R16"; else ko "$nom : chemin $cy sans R16"; fi
    elif [ "$cy" = "$attendu" ] && [ "$t" = "Bruit bleu" ] && [ "$cr" = RGBA ] && sous "$e" 2; then
        ok "$nom : chemin 10 bits et tramage du shader si actif, RGBA si coupé, même image (écart $e)"
    elif [ "$hw" = 1 ] && [ "$cy" = YUV420P10LE ]; then
        info "VA-API indisponible ici (décodage logiciel) — contrôle P010 ignoré"
    else
        ko "$nom : chemins $cy / $cr, tramage « $t », écart $e"
    fi
    n=$((n+1))
done

echo "=== 11. Tramage actif / inactif (chemin 10 bits) ==="
seance10 deg10.mkv 1 0 Aucun t-aucun
seance10 deg10.mkv 1 0 Ordonne t-ordonne
set -- $(sauts t-aucun-s.png); pa=$1; ma=$2
set -- $(sauts d9-yuv-s.png); pb=$1; mb=$2
set -- $(sauts t-ordonne-s.png); po=$1; mo=$2
set -- $(sauts d9-rgba-s.png); pr=$1; mr=$2
echo "    sauts : aucun $pa % (moyenne $ma), bruit bleu $pb % ($mb), ordonné $po % ($mo) ; chemin RGBA (libplacebo, bruit bleu) $pr % ($mr)"
echo "    tramage journalisé : « $(tramage t-aucun) » / « $(tramage d9-yuv) » / « $(tramage t-ordonne) »"
if [ "$DIX" = 1 ] && python3 -c "
import sys
pa, pb, po, ma, mb, mo = map(float, sys.argv[1:])
sys.exit(0 if pa > 0 and pb > 3 * pa and po > 3 * pa and abs(mb - ma) < 0.5 and abs(mo - ma) < 0.5 else 1)" \
    "$pa" "$pb" "$po" "$ma" "$mb" "$mo" && [ "$(tramage t-aucun)" = Aucun ]; then
    ok "le tramage du shader suit le réglage : marches sans, bruit fin avec (niveau moyen inchangé)"
elif [ "$DIX" = 0 ]; then
    info "R16 indisponible : contrôle du tramage du shader ignoré"
else
    ko "tramage : aucun $pa %, bleu $pb %, ordonné $po % (moyennes $ma / $mb / $mo)"
fi

echo "=== 12. Bascule en cours de lecture (10 bits) ==="
config 1 0 BruitBleu; lance deg10.mkv bascule10
pause; capture b10-avant
xdotool key --window "$ID" ctrl+h 2>/dev/null; sleep 0.3; lecture; sleep 1; pause; capture b10-miroir
c_miroir=$(chemin bascule10)
xdotool key --window "$ID" ctrl+h 2>/dev/null; sleep 0.3; lecture; sleep 1; pause; capture b10-apres
c_apres=$(chemin bascule10); fin
e_m=$(ecart b10-avant b10-miroir miroir); e_a=$(ecart b10-avant b10-apres)
n10=$(nb_chemin bascule10 "YUV420P10LE")
echo "    miroir : chemin $c_miroir, écart au miroir de l'original $e_m ; retiré : chemin $c_apres ($n10 passages en 10 bits), écart $e_a"
if [ "$DIX" = 0 ]; then
    info "R16 indisponible : bascule 10 bits ignorée"
elif [ "$c_miroir" = RGBA ] && [ "$n10" -ge 2 ] && [ "$c_apres" = YUV420P10LE ] && sous "$e_m" 3 && sous "$e_a" 2; then
    ok "le filtre CPU fait repasser en RGBA (tramage libplacebo), son retrait ramène le chemin 10 bits"
else
    ko "bascule 10 bits : miroir $c_miroir (écart $e_m), après $c_apres (écart $e_a, $n10 passages)"
fi

echo "=== 13. Capture de l'image affichée (10 bits) ==="
if [ -s "$BASE/d9-yuv-s.png" ] && [ -s "$BASE/d9-rgba-s.png" ]; then
    r=$(python3 - "$BASE/d9-yuv-s.png" "$BASE/d9-rgba-s.png" <<'PY'
import sys
import numpy as np
from PIL import Image
a = np.asarray(Image.open(sys.argv[1]).convert("RGB"), dtype=float)
b = np.asarray(Image.open(sys.argv[2]).convert("RGB"), dtype=float)
print("%dx%d %dx%d %.2f" % (a.shape[1], a.shape[0], b.shape[1], b.shape[0], abs(a - b).mean() if a.shape == b.shape else 999))
PY
)
    set -- $r
    echo "    capture 10 bits $1, capture RGBA $2, écart moyen $3"
    if [ "$1" = 640x360 ] && [ "$1" = "$2" ] && sous "$3" 2; then
        ok "la capture du chemin 10 bits est celle du chemin RGBA (écart $3)"
    else
        ko "capture 10 bits : $r"
    fi
else
    ko "capture 10 bits absente"
fi

echo "=== 14. Teinte du chemin RGBA 10 bits (swscale) contre le shader ==="
seance10 deg10.mkv 0 0 Aucun t-rgba-aucun
cr=$(chemin t-rgba-aucun); e=$(ecart t-aucun t-rgba-aucun)
set -- $(sauts t-aucun-s.png); ma=$2
set -- $(sauts t-rgba-aucun-s.png); mra=$2
set -- $(sauts d9-yuv-s.png); mb=$2
set -- $(sauts d9-rgba-s.png); mrb=$2
echo "    sans tramage : chemin $cr, écart moyen $e/255, niveau moyen shader $ma / RGBA $mra ; bruit bleu : shader $mb / RGBA $mrb"
if [ "$DIX" = 0 ]; then
    info "R16 indisponible : comparaison avec le shader ignorée"
elif [ "$cr" = RGBA ] && sous "$e" 1 && python3 -c "
import sys
ma, mra, mb, mrb = map(float, sys.argv[1:])
sys.exit(0 if abs(ma - mra) < 0.5 and abs(mb - mrb) < 0.5 else 1)" "$ma" "$mra" "$mb" "$mrb"; then
    ok "le chemin RGBA rend la teinte du shader (écart $e, niveaux $ma / $mra, tramés $mb / $mrb)"
else
    ko "teinte RGBA : chemin $cr, écart $e, niveaux $ma / $mra, tramés $mb / $mrb"
fi

echo
echo "=== Bilan : $PASS réussite(s), $FAIL échec(s) ==="
[ "$FAIL" -eq 0 ]
