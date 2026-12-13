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
#   6. changement de taille : fenêtre plus petite que la vidéo → surface réduite par `scale_vaapi`
#      exportée elle aussi en dmabuf (aucun rapatriement) ; plein écran → surface du décodeur ;
#      chaque capture (fenêtre, plein écran, fenêtre) identique à celle du réglage coupé ;
#   7. repli forcé (`RMPLAYER_BANC_DMABUF=refus-import`) : refus journalisé une fois, retour au
#      rendu avec rapatriement, lecture et image intactes ;
#   8. image fausse à la vérification (`RMPLAYER_BANC_DMABUF=image-fausse`) : refus, la copie est
#      affichée (capture identique à la référence) ;
#   9. 20 s de lecture 1080p en dmabuf : aucune barrière GPU dépassée, aucune erreur de décodage,
#      fermeture propre (images importées comptées) ;
#  10. redimensionnement pendant la lecture (`RMPLAYER_BANC_TAILLES`, 10 tailles) : chaque taille
#      vérifiée une fois, aucune taille déjà vue revérifiée, descripteurs de fichier stables (pas de
#      fuite de dmabuf), capture finale identique au réglage coupé ;
#  11. saut en pause en fenêtre réduite (source 1080p) : l'image suit, toujours en dmabuf réduit ;
#  12. repli forcé en fenêtre réduite : refus journalisé une fois, rapatriement, image intacte ;
#  13. 4K (HEVC 2160p) en fenêtre réduite : dmabuf réduit, capture identique au réglage coupé ;
#  14. désentrelacement (`deinterlace_vaapi` dans le même graphe, source 1080i) : dmabuf, capture
#      identique au réglage coupé ;
#  15. mesure (informative, aucun seuil) : CPU du fil de décodage et du fil d'interface, octets
#      copiés par image, dmabuf contre réglage coupé, fenêtre ~1280×720, 1080p et 4K.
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
$FF -f lavfi -i "color=c=red:s=1920x1080:r=24:d=60,hue=h=t*12" -c:v libx264 -preset ultrafast -g 24 -y "$BASE/teinte1080.mp4"
# 4K : une image de mire répétée (geq en 2160p est lent), HEVC par VA-API (libx264 sinon).
$FF -f lavfi -i "color=c=black:s=3840x2160:d=1,format=rgb24,geq=r='X*255/W':g='Y*255/H':b='128+90*sin(X/71)'" -frames:v 1 -y "$BASE/mire4k.png"
$FF -vaapi_device /dev/dri/renderD128 -loop 1 -framerate 24 -t 20 -i "$BASE/mire4k.png" \
    -vf "scale=out_color_matrix=bt709:out_range=tv,format=nv12,hwupload" \
    -c:v hevc_vaapi -rc_mode CQP -qp 12 -g 24 -colorspace bt709 -color_range tv -y "$BASE/mire4k.mkv" 2>/dev/null \
    || $FF -loop 1 -framerate 24 -t 20 -i "$BASE/mire4k.png" -vf "scale=out_color_matrix=bt709:out_range=tv,format=yuv420p" \
        -c:v libx264 -preset ultrafast -crf 12 -g 24 -colorspace bt709 -color_range tv -y "$BASE/mire4k.mkv"
# 1080i : mire FIXE dont les deux champs diffèrent (lignes paires et impaires), codée entrelacée,
# champ haut d'abord. Fixe : les deux lancements capturent la même image quelle que soit l'image
# où tombe la pause (une mire en mouvement donnerait des positions décalées de 40 ms).
$FF -f lavfi -i "color=c=black:s=1920x1080:r=25:d=20,format=rgb24,geq=r='X*255/W':g='mod(Y,2)*160+Y*80/H':b='128+90*sin(X/41)'" \
    -vf "scale=out_color_matrix=bt709:out_range=tv,format=yuv420p,setfield=tff" -flags +ildct+ilme -x264opts tff=1 \
    -c:v libx264 -preset ultrafast -crf 14 -g 25 -colorspace bt709 -color_range tv -y "$BASE/mire1080i.mp4"
for m in mire.mp4 teinte.mp4 mire1080.mp4 teinte1080.mp4 mire4k.mkv mire1080i.mp4; do
    [ -s "$BASE/$m" ] || { echo "mire non fabriquée : $m"; exit 2; }
done

# Lance le lecteur et échantillonne, toutes les 0,5 s, ses descripteurs de fichier (`fds.txt` :
# « t n ») et le temps CPU de chacun de ses fils (`cpu.txt` : « t fil utime stime », en ticks).
cat > "$BASE/lancer-kp.sh" <<'EOS'
#!/usr/bin/env bash
duree=$1 d=$2; shift 2
"$@" >"$d/log.txt" 2>&1 &
P=$!
( sleep "$duree"; kill $P 2>/dev/null ) & W=$!
t0=$(date +%s%N)
while kill -0 $P 2>/dev/null; do
    t=$(( ($(date +%s%N) - t0) / 100000000 ))
    echo "$t $(ls /proc/$P/fd 2>/dev/null | wc -l)" >> "$d/fds.txt"
    for s in /proc/$P/task/*/stat; do
        read -r ligne < "$s" 2>/dev/null || continue
        nom=${ligne#*(}; nom=${nom%)*}; nom=${nom// /_}; reste=${ligne##*) }
        set -- $reste
        echo "$t $nom ${12} ${13}" >> "$d/cpu.txt"
    done
    sleep 0.5
done
wait $P; r=$?
kill $W 2>/dev/null
echo $r > "$d/sortie.txt"
EOS

# lancer <nom> <clip> <dmabuf true|false> <scénario> <durée max s> [plein écran 1|0] [variable=valeur…]
# Variables d'environnement facultatives : KCONF (JSON ajouté à la section « video »).
# Lance le lecteur dans un KWin virtuel (Wayland) ; le scénario se termine par `lecture.fermer`.
lancer() {
    local n=$1 clip=$2 dm=$3 sc=$4 duree=$5 plein=${6:-1}; shift 5; [ $# -gt 0 ] && shift
    local envx="$*"
    local d="$BASE/$n"
    # Fermeture propre (raccourci « Fermer ») 1,5 s après la dernière action, sauf si déjà prévue.
    if [[ "$sc" != *lecture.fermer* ]]; then
        local der; der=$(echo "$sc" | tr ',' '\n' | cut -d: -f1 | sort -n | tail -1)
        sc="$sc,$((der + 1500)):lecture.fermer"
    fi
    rm -rf "$d"; mkdir -p "$d/conf/rmplayer" "$d/cache" "$d/caps"
    printf '{"video":{"affichage_dmabuf":%s%s},"interface":{"screenshots_dir":"%s"}}\n' "$dm" "${KCONF:+,$KCONF}" "$d/caps" \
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
        WAYLAND_DISPLAY=$sock bash '$BASE/lancer-kp.sh' $duree '$d' '$KP' $opt_plein '$clip'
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
SC6="3000:image.capture,3500:affichage.plein_ecran,6000:image.capture,6500:affichage.plein_ecran,9000:image.capture"
lancer taille "$BASE/mire1080.mp4" true "$SC6" 20 0
lancer taille-ref "$BASE/mire1080.mp4" false "$SC6" 20 0
journal taille | grep -o "Chemin d'affichage : .*" | sed 's/^/      /'
n_red=$(nb taille "importée sans copie (dmabuf, 1920x1080 → ")
n_rap=$(nb taille "Chemin d'affichage : conversion couleur")
e6a=$(ecart "$(capture taille 1)" "$(capture taille-ref 1)"); e6b=$(ecart "$(capture taille 2)" "$(capture taille-ref 2)")
e6c=$(ecart "$(capture taille 3)" "$(capture taille-ref 3)")
info "tailles vérifiées : $(journal taille | grep -o 'première image [0-9x]*' | awk '{print $3}' | tr '\n' ' ')"
[ "$n_red" -ge 2 ] && [ "$n_rap" = 0 ] && [ "$(inf2 "$e6a")" = 1 ] && [ "$(inf2 "$e6b")" = 1 ] && [ "$(inf2 "$e6c")" = 1 ] \
    && [ "$(cat "$BASE/taille/sortie.txt")" = 0 ] \
    && ok "fenêtre réduite → dmabuf réduit ($n_red fois, aucun rapatriement), captures = réglage coupé (fenêtre $e6a, plein écran $e6b, fenêtre $e6c)" \
    || ko "taille : $n_red passages en dmabuf réduit, $n_rap rapatriements, écarts $e6a / $e6b / $e6c, sortie $(cat "$BASE/taille/sortie.txt")"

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

echo "=== 10. Redimensionnement pendant la lecture (10 tailles) ==="
# De 1500x900 à 700x450 puis retour par des tailles déjà vues ; capture à la fin.
T10="2000:1500x900,2600:1300x800,3200:1100x700,3800:900x600,4400:700x450,5000:900x600,5600:1100x700,6200:1300x800,6800:1500x900,7400:1100x700"
lancer redim "$BASE/mire1080.mp4" true "9500:image.capture" 20 0 RMPLAYER_BANC_TAILLES=$T10
lancer redim-ref "$BASE/mire1080.mp4" false "9500:image.capture" 20 0 RMPLAYER_BANC_TAILLES=$T10
vues=$(journal redim | grep -o 'première image [0-9x]*' | awk '{print $3}')
n_vues=$(echo "$vues" | grep -c .); n_dist=$(echo "$vues" | sort -u | grep -c .)
# fds.txt : temps en dixièmes de seconde.
fd_debut=$(awk '$1>=15 && $1<=19 {print $2}' "$BASE/redim/fds.txt" | sort -n | tail -1)
fd_max=$(awk '$1>=20 && $1<=95 {print $2}' "$BASE/redim/fds.txt" | sort -n | tail -1)
fd_fin=$(awk '$1>=80 && $1<=95 {print $2}' "$BASE/redim/fds.txt" | sort -n | tail -1)
e10=$(ecart "$(capture redim 1)" "$(capture redim-ref 1)")
err10=$(journal redim | grep -ci "barrière GPU non franchie\|Failed to\|error while decoding\|No surface\|impossible")
info "tailles vérifiées ($n_vues) : $(echo $vues) ; fd : $fd_debut au départ, $fd_max au plus haut, $fd_fin à la fin"
info "$(journal redim | grep -o '[0-9]* images importées sans copie')"
[ "$n_vues" -ge 5 ] && [ "$n_vues" = "$n_dist" ] && [ -n "$fd_debut" ] && [ -n "$fd_fin" ] && [ "$fd_fin" -le $((fd_debut + 12)) ] \
    && [ "$err10" = 0 ] && [ "$(inf2 "$e10")" = 1 ] && [ "$(cat "$BASE/redim/sortie.txt")" = 0 ] \
    && ok "$n_vues tailles vérifiées une fois chacune, retours sans revérification, fd stables ($fd_debut → $fd_fin), capture = réglage coupé (écart $e10)" \
    || ko "redimensionnement : $n_vues vérifications ($n_dist distinctes), fd $fd_debut → $fd_fin (max $fd_max), $err10 erreurs, écart $e10, sortie $(cat "$BASE/redim/sortie.txt")"

echo "=== 11. Saut en pause en fenêtre réduite (1080p) ==="
lancer saut-red "$BASE/teinte1080.mp4" true "3000:lecture.pause,3800:image.capture,4200:nav.avancer5,5500:image.capture,6000:lecture.pause,7500:image.capture" 20 0
e11=$(ecart "$(capture saut-red 1)" "$(capture saut-red 2)")
[ "$e11" != "absente" ] && [ "$e11" != "taille" ] && "$PY" -c "import sys; sys.exit(0 if float(sys.argv[1]) > 10 else 1)" "$e11" \
    && [ "$(nb saut-red 'importée sans copie (dmabuf, 1920x1080 → ')" -ge 1 ] && [ "$(nb saut-red "Chemin d'affichage : conversion")" = 0 ] && [ "$(nb saut-red refusé)" = 0 ] \
    && ok "l'image suit le saut en pause (écart $e11/255), toujours en dmabuf réduit" \
    || ko "saut en pause réduit : écart $e11, chemin « $(journal saut-red | grep -o "Chemin d'affichage : .*" | tail -1) »"

echo "=== 12. Repli forcé en fenêtre réduite ==="
lancer refus-red "$BASE/mire1080.mp4" true "4000:image.capture" 15 0 RMPLAYER_BANC_DMABUF=refus-import
lancer red-ref "$BASE/mire1080.mp4" false "4000:image.capture" 15 0
e12=$(ecart "$(capture refus-red 1)" "$(capture red-ref 1)")
[ "$(nb refus-red 'Affichage dmabuf refusé')" = 1 ] && [[ "$(dernier_chemin refus-red)" == *"GPU (YUV)"* ]] \
    && [ "$(nb refus-red 'importée sans copie (dmabuf, 1920x1080 → ')" -ge 1 ] \
    && [ "$(cat "$BASE/refus-red/sortie.txt")" = 0 ] && [ "$(inf2 "$e12")" = 1 ] \
    && ok "dmabuf réduit puis refus journalisé une fois, retour au rapatriement, image intacte (écart $e12), sortie propre" \
    || ko "repli réduit : $(nb refus-red 'Affichage dmabuf refusé') refus, chemin « $(dernier_chemin refus-red) », écart $e12, sortie $(cat "$BASE/refus-red/sortie.txt")"

echo "=== 13. 4K en fenêtre réduite ==="
lancer k4 "$BASE/mire4k.mkv" true "4000:image.capture" 15 0
lancer k4-ref "$BASE/mire4k.mkv" false "4000:image.capture" 15 0
c13=$(journal k4 | grep -o "Chemin d'affichage : .*" | tail -1 | sed "s/Chemin d'affichage : //"); e13=$(ecart "$(capture k4 1)" "$(capture k4-ref 1)")
[[ "$c13" == *"3840x2160 → "* ]] && [ "$(inf2 "$e13")" = 1 ] && [ "$(cat "$BASE/k4/sortie.txt")" = 0 ] \
    && ok "4K : « $c13 », capture = réglage coupé (écart $e13)" \
    || ko "4K : chemin « $c13 », écart $e13, sortie $(cat "$BASE/k4/sortie.txt")"

echo "=== 14. Désentrelacement (deinterlace_vaapi dans le même graphe, 1080i) ==="
KCONF='"deinterlace":true' lancer dei "$BASE/mire1080i.mp4" true "3000:lecture.pause,3800:image.capture" 15 1
KCONF='"deinterlace":true' lancer dei-ref "$BASE/mire1080i.mp4" false "3000:lecture.pause,3800:image.capture" 15 1
c14=$(journal dei | grep -o "Chemin d'affichage : .*" | tail -1 | sed "s/Chemin d'affichage : //"); e14=$(ecart "$(capture dei 1)" "$(capture dei-ref 1)")
info "référence : $(journal dei-ref | grep -o 'Traitement par le GPU actif.*' | head -1)"
[[ "$c14" == *deinterlace_vaapi* ]] && [[ "$c14" == *dmabuf* ]] && [ "$(nb dei 'vérifiée')" -ge 1 ] && [ "$(inf2 "$e14")" = 1 ] \
    && ok "1080i : « $c14 », capture = réglage coupé (écart $e14)" \
    || ko "désentrelacement : chemin « $c14 », écart $e14"

echo "=== 15. Mesure : CPU des fils et octets copiés (fenêtre, informative) ==="
# cpu <nom> <fil|*> : % d'un cœur entre 4 s et 12 s (« * » : tout le processus) (cpu.txt : dixièmes de seconde, ticks de 10 ms).
cpu() {
    "$PY" - "$BASE/$1/cpu.txt" "$2" <<'EOF'
import sys
fil = sys.argv[2]
pts = {}
for l in open(sys.argv[1]):
    t, n, u, s = l.split()
    if n == fil or fil == "*":
        pts[int(t)] = pts.get(int(t), 0) + int(u) + int(s)
ts = sorted(t for t in pts if 40 <= t <= 120)
print("%.1f" % ((pts[ts[-1]] - pts[ts[0]]) / ((ts[-1] - ts[0]) / 10)) if len(ts) > 1 else "?")
EOF
}
printf '      %-22s %10s %10s %10s %11s  %s\n' "cas" "décodage" "interface" "processus" "taille" "octets copiés/image"
for src in mire1080.mp4:1080p mire4k.mkv:4K; do
    f=${src%%:*}; nom=${src##*:}
    for dm in true false; do
        n="mesure-$nom-$dm"
        lancer "$n" "$BASE/$f" $dm "13000:lecture.fermer" 25 0
        taille=$(journal "$n" | grep -o 'Traitement par le GPU actif : [0-9x]* → [0-9]*x[0-9]*' | head -1 | awk '{print $NF}')
        l=${taille%x*}; h=${taille#*x}
        if [ "$dm" = true ] && [ "$(nb "$n" "Chemin d'affichage : conversion")" = 0 ]; then
            oct="0 (dmabuf)"
        else
            # Rapatriement de la surface réduite, copie des plans, téléversement : 3 × l×h×1,5.
            oct="$(( l * h * 3 / 2 * 3 / 1024 )) Kio (3 × $(( l * h * 3 / 2 / 1024 )) Kio)"
        fi
        printf '      %-22s %9s%% %9s%% %9s%% %11s  %s\n' "$nom dmabuf=$dm" "$(cpu "$n" rmplayer-decoda)" "$(cpu "$n" rmplayer)" "$(cpu "$n" '*')" "$taille" "$oct"
    done
done

echo "verif-dmabuf : $PASS réussis, $FAIL échecs"
[ "$FAIL" = 0 ]
