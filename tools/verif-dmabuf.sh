#!/usr/bin/env bash
# verif-dmabuf.sh — affichage sans copie (étape 3 de `docs/ETUDE-RENDU-YUV.md`) : la surface
# VA-API exportée en dmabuf et importée en EGLImage doit donner **la même image** que le chemin
# avec rapatriement, et tout ce qui l'empêche doit retomber sur ce chemin sans planter ni afficher
# d'image noire.
#
# **Où tourner.** L'import exige un contexte EGL : eframe (glutin, `FallbackEgl`) prend GLX sous
# X11, donc Xvfb ne prouve que le repli. Le banc lance un **KWin Wayland virtuel** (`kwin_wayland
# --virtual`, aucun écran, bus D-Bus privé) : le lecteur y est un vrai client Wayland/EGL sur la
# carte graphique, sans ouvrir de fenêtre sur le bureau. Pas d'outil d'envoi de touches sous
# Wayland : les actions passent par `RMPLAYER_BANC_SCENARIO` (`ms:action`, identifiants des
# raccourcis), et les captures sont celles de l'« image affichée » (touche S : relecture de la
# texture convertie).
#
# Contrôles :
#   0. sous Xvfb (GLX) : la sonde dit « contexte non EGL », le chemin YUV avec rapatriement sert, le
#      lecteur ne plante pas ;
#   1. sous Wayland : sonde disponible, première image vérifiée contre sa copie, chemin dmabuf ;
#   2. capture de l'image affichée, dmabuf contre réglage coupé : écart moyen < 2/255 (NV12 8 bits) ;
#   3. même chose en P010 (HEVC Main10, tramage du shader) ;
#   4. bascule en cours de lecture : miroir (filtre CPU) → chemin RGBA et image retournée ; miroir
#      retiré → retour au dmabuf et image d'origine ;
#   5. saut en pause : l'image affichée suit le saut (teinte tournante), toujours en dmabuf ;
#   6. changement de taille : fenêtre plus petite que la vidéo → réduction `scale_vaapi` et
#      rapatriement ; plein écran → dmabuf ; capture identique à la référence ;
#   7. repli forcé (`RMPLAYER_BANC_DMABUF=refus-import`) : refus journalisé une fois, retour au
#      rendu avec rapatriement, lecture et image intactes ;
#   8. image fausse à la vérification (`RMPLAYER_BANC_DMABUF=image-fausse`) : refus, la copie est
#      affichée (capture identique à la référence) ;
#   9. 20 s de lecture 1080p en dmabuf : aucune barrière GPU dépassée, aucune erreur de décodage,
#      fermeture propre (images importées comptées).
#
# Usage : tools/verif-dmabuf.sh
#   KP=<binaire> et KP_TMP=<dossier> pour une autre copie de travail.
#   Sortie 3 si VA-API ou kwin_wayland manquent (banc IGNORÉ).
set -u
cd "$(dirname "$0")/.."
KP="${KP:-./target/release/rmplayer}"
BASE="${KP_TMP:-/tmp}/kp-dmabuf"
export LD_LIBRARY_PATH=/opt/ffmpeg-7.1/lib
export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"

PASS=0; FAIL=0
ok() { echo "  ✔ $1"; PASS=$((PASS+1)); }
ko() { echo "  ✗ ÉCHEC : $1"; FAIL=$((FAIL+1)); }
info() { echo "  · $1"; }

[ -x "$KP" ] || { echo "binaire absent : compilez d'abord (cargo build --release)"; exit 2; }
for outil in ffmpeg dbus-run-session Xvfb; do
    command -v "$outil" >/dev/null || { echo "outil manquant : $outil"; exit 2; }
done
command -v kwin_wayland >/dev/null || { echo "BANC IGNORÉ : kwin_wayland absent"; exit 3; }
[ -e /dev/dri/renderD128 ] || { echo "BANC IGNORÉ : pas de GPU (renderD128)"; exit 3; }
PY=""
for c in "${KP_PYTHON:-}" "$(command -v python3)" /usr/bin/python3; do
    [ -n "$c" ] && [ -x "$c" ] && "$c" -c 'import numpy, PIL' 2>/dev/null && { PY=$c; break; }
done
[ -n "$PY" ] || { echo "python3 avec numpy et PIL introuvable"; exit 2; }

rm -rf "$BASE"; mkdir -p "$BASE"
FF="env -u LD_LIBRARY_PATH /usr/bin/ffmpeg -hide_banner -loglevel error"
MIRE="color=c=black:s=640x360:r=24:d=40,format=rgb24,geq=r='X*255/W':g='Y*255/H':b='128+90*sin(X/23)'"
$FF -f lavfi -i "$MIRE" -vf "scale=out_color_matrix=bt709:out_range=tv,format=yuv420p" \
    -c:v libx264 -preset ultrafast -profile:v high -crf 6 -g 24 -colorspace bt709 -color_range tv -y "$BASE/mire.mp4"
$FF -f lavfi -i "color=c=black:s=1920x1080:r=24:d=40,format=rgb24,geq=r='X*255/W':g='Y*255/H':b='128+90*sin(X/41)'" \
    -vf "scale=out_color_matrix=bt709:out_range=tv,format=yuv420p" \
    -c:v libx264 -preset ultrafast -profile:v high -crf 10 -g 24 -colorspace bt709 -color_range tv -y "$BASE/mire1080.mp4"
$FF -vaapi_device /dev/dri/renderD128 -f lavfi -i "$MIRE" \
    -vf "scale=out_color_matrix=bt709:out_range=tv,format=p010le,hwupload" \
    -c:v hevc_vaapi -profile:v main10 -rc_mode CQP -qp 2 -g 24 -colorspace bt709 -color_range tv -y "$BASE/mire10.mkv" 2>/dev/null
# Teinte tournante : 12° par seconde.
$FF -f lavfi -i "color=c=red:s=640x360:r=24:d=80,hue=h=t*12" -c:v libx264 -preset ultrafast -g 24 -y "$BASE/teinte.mp4"
[ -s "$BASE/mire.mp4" ] && [ -s "$BASE/teinte.mp4" ] || { echo "mires non fabriquées"; exit 2; }

# lancer <nom> <clip> <dmabuf true|false> <scénario> <durée max s> [plein écran 1|0] [variable=valeur]
# Lance le lecteur dans un KWin virtuel (Wayland) ; le scénario se termine par `lecture.fermer`.
lancer() {
    local n=$1 clip=$2 dm=$3 sc=$4 duree=$5 plein=${6:-1} envx=${7:-}
    local d="$BASE/$n"
    # Fermeture propre (raccourci « Fermer ») 1,5 s après la dernière action, sauf si déjà prévue.
    if [[ "$sc" != *lecture.fermer* ]]; then
        local der; der=$(echo "$sc" | tr ',' '\n' | cut -d: -f1 | sort -n | tail -1)
        sc="$sc,$((der + 1500)):lecture.fermer"
    fi
    rm -rf "$d"; mkdir -p "$d/conf/rmplayer" "$d/cache" "$d/caps"
    printf '{"video":{"affichage_dmabuf":%s},"interface":{"screenshots_dir":"%s"}}\n' "$dm" "$d/caps" \
        > "$d/conf/rmplayer/config.json"
    local sock="wl-kp-dmabuf-$$-$n"
    local opt_plein=""; [ "$plein" = 1 ] && opt_plein="--fullscreen"
    env -u DISPLAY XDG_SESSION_TYPE=wayland XDG_CONFIG_HOME="$d/conf" XDG_CACHE_HOME="$d/cache" \
        RUST_LOG=rmplayer=info RMPLAYER_INSTANCE_UNIQUE=0 RMPLAYER_BANC_SCENARIO="$sc" $envx \
        timeout $((duree + 20)) dbus-run-session -- bash -c "
        kwin_wayland --virtual --no-lockscreen --no-global-shortcuts --socket $sock \
            --width ${KW:-2560} --height ${KH:-1440} >'$d/kwin.log' 2>&1 &
        K=\$!
        for i in \$(seq 100); do [ -S \"\$XDG_RUNTIME_DIR/$sock\" ] && break; sleep 0.1; done
        WAYLAND_DISPLAY=$sock timeout $duree '$KP' $opt_plein '$clip' >'$d/log.txt' 2>&1
        echo \$? > '$d/sortie.txt'
        kill \$K 2>/dev/null; wait \$K 2>/dev/null
    " >/dev/null 2>&1
}
# Journal sans couleurs.
journal() { sed 's/\x1b\[[0-9;]*m//g' "$BASE/$1/log.txt"; }
dernier_chemin() { journal "$1" | grep -o "Chemin d'affichage : [a-zA-Z ()-]*" | tail -1 | sed 's/Chemin d.affichage : //'; }
nb() { journal "$1" | grep -c -- "$2"; }
# capture <nom> <rang> : chemin de la n-ième capture (1 = la première).
capture() { ls "$BASE/$1/caps/"*.png 2>/dev/null | sort | sed -n "${2}p"; }
# ecart <a.png> <b.png> [miroir] : écart moyen RVB (niveaux sur 255), « taille » si différentes.
ecart() {
    "$PY" - "$1" "$2" "${3:-}" <<'EOF'
import sys, numpy as np
from PIL import Image
try:
    a = np.asarray(Image.open(sys.argv[1]).convert('RGB')).astype(int)
    b = np.asarray(Image.open(sys.argv[2]).convert('RGB')).astype(int)
except Exception:
    print("absente"); sys.exit()
if sys.argv[3] == "miroir":
    b = b[:, ::-1]
print("taille" if a.shape != b.shape else "%.3f" % np.abs(a - b).mean())
EOF
}
inf2() { "$PY" -c "import sys; print(1 if sys.argv[1] not in ('taille','absente') and float(sys.argv[1]) < 2.0 else 0)" "$1"; }

echo "=== 0. Sous Xvfb (GLX) : repli ==="
XD=:97
Xvfb $XD -screen 0 1500x900x24 >/dev/null 2>&1 & XP=$!
sleep 1
d="$BASE/xvfb"; mkdir -p "$d/conf/rmplayer" "$d/cache" "$d/caps"
printf '{"video":{"affichage_dmabuf":true},"interface":{"screenshots_dir":"%s"}}\n' "$d/caps" > "$d/conf/rmplayer/config.json"
env -u WAYLAND_DISPLAY DISPLAY=$XD XDG_SESSION_TYPE=x11 XDG_CONFIG_HOME="$d/conf" XDG_CACHE_HOME="$d/cache" \
    RUST_LOG=rmplayer=info RMPLAYER_INSTANCE_UNIQUE=0 RMPLAYER_BANC_SCENARIO="3000:image.capture,4000:lecture.fermer" \
    timeout 20 "$KP" "$BASE/mire.mp4" > "$d/log.txt" 2>&1
echo $? > "$d/sortie.txt"
kill $XP 2>/dev/null; wait $XP 2>/dev/null
s0=$(nb xvfb "contexte non EGL"); c0=$(dernier_chemin xvfb)
info "sonde : $(journal xvfb | grep -o 'Affichage dmabuf : sonde.*' | head -1)"
[ "$s0" -ge 1 ] && [ "$(nb xvfb 'importée sans copie')" = 0 ] && [[ "$c0" == *"GPU (YUV)"* ]] && [ "$(cat "$d/sortie.txt")" = 0 ] \
    && [ -n "$(capture xvfb 1)" ] \
    && ok "GLX : sonde « non EGL », chemin « $c0 », capture faite, sortie propre" \
    || ko "GLX : sonde $s0, chemin « $c0 », sortie $(cat "$d/sortie.txt"), capture « $(capture xvfb 1) »"

echo "=== 1-2. Wayland (KWin virtuel) : import vérifié, capture identique (NV12) ==="
lancer nv12-on "$BASE/mire.mp4" true "3000:image.capture" 15 1
c1=$(dernier_chemin nv12-on)
info "sonde : $(journal nv12-on | grep -o 'Affichage dmabuf : sonde.*' | head -1)"
info "$(journal nv12-on | grep -o 'première image.*' | head -1)"
if [ "$(nb nv12-on 'import disponible')" = 0 ]; then
    echo "BANC IGNORÉ : import dmabuf indisponible dans le KWin virtuel ($(journal nv12-on | grep -o 'sonde.*' | head -1))"
    exit 3
fi
[ "$(nb nv12-on 'vérifiée (écart moyen 0')" -ge 1 ] && [[ "$c1" == *dmabuf* ]] && [ "$(cat "$BASE/nv12-on/sortie.txt")" = 0 ] \
    && ok "sonde disponible, première image vérifiée, chemin « $c1 », fermeture propre" \
    || ko "vérification ou chemin : « $c1 », sortie $(cat "$BASE/nv12-on/sortie.txt")"
lancer nv12-off "$BASE/mire.mp4" false "3000:image.capture" 15 1
e2=$(ecart "$(capture nv12-on 1)" "$(capture nv12-off 1)")
[ "$(inf2 "$e2")" = 1 ] && ok "capture dmabuf = capture avec rapatriement (écart $e2/255)" \
    || ko "écart dmabuf / rapatriement : $e2"

echo "=== 3. P010 (HEVC Main10, tramage du shader) ==="
if [ -s "$BASE/mire10.mkv" ]; then
    lancer p010-on "$BASE/mire10.mkv" true "3000:image.capture" 15 1
    lancer p010-off "$BASE/mire10.mkv" false "3000:image.capture" 15 1
    c3=$(journal p010-on | grep -o "Chemin d'affichage : .*" | tail -1); e3=$(ecart "$(capture p010-on 1)" "$(capture p010-off 1)")
    [[ "$c3" == *dmabuf* ]] && [[ "$c3" == *P010* ]] && [ "$(inf2 "$e3")" = 1 ] \
        && ok "P010 : chemin « $c3 », écart $e3/255" || ko "P010 : chemin « $c3 », écart $e3"
else
    info "HEVC Main10 non encodable ici : contrôle ignoré"
fi

echo "=== 4. Bascule en cours de lecture (miroir) ==="
lancer bascule "$BASE/mire.mp4" true "2500:image.capture,3000:image.miroir_h,4500:image.capture,5000:image.miroir_h,6500:image.capture" 20 1
journal bascule | grep -o "Chemin d'affichage : [a-zA-Z ()-]*" | sed 's/^/      /'
e4m=$(ecart "$(capture bascule 1)" "$(capture bascule 2)" miroir); e4a=$(ecart "$(capture bascule 1)" "$(capture bascule 3)")
seq4=$(journal bascule | grep -o "Chemin d'affichage : [a-z ]*" | awk '{print $NF}' | tr '\n' ' ')
[ "$(inf2 "$e4m")" = 1 ] && [ "$(inf2 "$e4a")" = 1 ] && [ "$(nb bascule 'CPU (RGBA)')" -ge 1 ] && [[ "$(dernier_chemin bascule)" == *dmabuf* ]] \
    && ok "miroir → RGBA, image retournée (écart $e4m) ; retiré → dmabuf, même image (écart $e4a)" \
    || ko "bascule : miroir $e4m, retour $e4a, chemins : $seq4"

echo "=== 5. Saut en pause ==="
lancer saut "$BASE/teinte.mp4" true "3000:lecture.pause,3800:image.capture,4200:nav.avancer5,5500:image.capture,6000:lecture.pause,7500:image.capture" 20 1
e5=$(ecart "$(capture saut 1)" "$(capture saut 2)")
info "écart avant/après le saut en pause : $e5 ; $(journal saut | grep -c 'Banc : action') actions jouées"
[ "$e5" != "absente" ] && [ "$e5" != "taille" ] && "$PY" -c "import sys; sys.exit(0 if float(sys.argv[1]) > 10 else 1)" "$e5" \
    && [[ "$(dernier_chemin saut)" == *dmabuf* ]] && [ "$(nb saut refusé)" = 0 ] \
    && ok "l'image suit le saut en pause (écart $e5/255), toujours en dmabuf" \
    || ko "saut en pause : écart $e5, chemin « $(dernier_chemin saut) »"

echo "=== 6. Changement de taille (fenêtre → plein écran → fenêtre) ==="
lancer taille "$BASE/mire1080.mp4" true "3000:image.capture,3500:affichage.plein_ecran,6000:image.capture,6500:affichage.plein_ecran,9000:image.capture" 20 0
lancer taille-ref "$BASE/mire1080.mp4" false "4000:image.capture" 15 1
journal taille | grep -o "Chemin d'affichage : [a-zA-Z0-9 ()_,-]*" | sed 's/^/      /'
n_red=$(journal taille | grep -c "Chemin d'affichage : conversion couleur par le GPU (YUV)"); n_dm=$(nb taille 'importée sans copie')
e6=$(ecart "$(capture taille 2)" "$(capture taille-ref 1)")
[ "$n_red" -ge 2 ] && [ "$n_dm" -ge 1 ] && [ "$(inf2 "$e6")" = 1 ] \
    && ok "fenêtre réduite → rapatriement ($n_red fois), plein écran → dmabuf ($n_dm fois), capture plein écran = référence (écart $e6)" \
    || ko "taille : $n_red passages réduits, $n_dm en dmabuf, écart $e6"

echo "=== 7. Repli forcé : import refusé en cours de lecture ==="
lancer refus "$BASE/mire.mp4" true "4000:image.capture" 15 1 RMPLAYER_BANC_DMABUF=refus-import
e7=$(ecart "$(capture refus 1)" "$(capture nv12-off 1)")
info "$(journal refus | grep -o 'Affichage dmabuf refusé.*' | head -1)"
[ "$(nb refus 'Affichage dmabuf refusé')" = 1 ] && [[ "$(dernier_chemin refus)" == *"GPU (YUV)"* ]] \
    && [ "$(cat "$BASE/refus/sortie.txt")" = 0 ] && [ "$(inf2 "$e7")" = 1 ] \
    && ok "refus journalisé une fois, retour au rapatriement, image intacte (écart $e7), sortie propre" \
    || ko "repli : $(nb refus 'Affichage dmabuf refusé') refus, chemin « $(dernier_chemin refus) », écart $e7, sortie $(cat "$BASE/refus/sortie.txt")"

echo "=== 8. Image fausse à la vérification ==="
lancer fausse "$BASE/mire.mp4" true "3000:image.capture" 15 1 RMPLAYER_BANC_DMABUF=image-fausse
e8=$(ecart "$(capture fausse 1)" "$(capture nv12-off 1)")
info "$(journal fausse | grep -o 'Affichage dmabuf refusé.*' | head -1 | cut -c1-150)"
[ "$(nb fausse 'image importée différente')" = 1 ] && [ "$(nb fausse 'import sans copie actif')" = 0 ] && [ "$(inf2 "$e8")" = 1 ] \
    && ok "image fausse refusée, la copie est affichée (écart $e8)" \
    || ko "image fausse : écart $e8, journal : $(journal fausse | grep -c dmabuf) lignes dmabuf"

echo "=== 9. 20 s de lecture 1080p : surfaces rendues, fermeture propre ==="
lancer duree "$BASE/mire1080.mp4" true "22000:lecture.fermer" 35 1
imp=$(journal duree | grep -o '[0-9]* images importées sans copie' | head -1)
err9=$(journal duree | grep -ci "barrière GPU non franchie\|Failed to\|error while decoding\|get_buffer\|No surface")
info "$imp ; sortie $(cat "$BASE/duree/sortie.txt")"
n9=${imp%% *}
[ "${n9:-0}" -ge 300 ] && [ "$err9" = 0 ] && [ "$(cat "$BASE/duree/sortie.txt")" = 0 ] \
    && ok "$imp en ~20 s, aucune erreur de surface ni barrière dépassée" \
    || ko "durée : « $imp », $err9 erreurs, sortie $(cat "$BASE/duree/sortie.txt")"

echo ""
echo "verif-dmabuf : $PASS réussis, $FAIL échecs"
[ "$FAIL" = 0 ]
