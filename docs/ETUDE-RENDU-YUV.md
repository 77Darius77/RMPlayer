# Étude — afficher l'image en YUV, convertie par un shader

Établie le 2026-12-12 sur la branche `affichage/sans-copie` (après `04d39b6`). **Étude seulement :
aucun code n'est modifié.** Ce qui est affirmé sur le code a été lu dans `src/` et dans les sources
des dépendances (`~/.cargo/registry`) ; chaque chiffre est mesuré, avec la commande qui le produit.

**Question.** Aujourd'hui, chaque image passe par `sws_scale` (CPU) pour devenir un tampon RGBA
8 bits (`scale_frame_to_rgba`, `src/player.rs`), téléversé ensuite dans une texture egui. Peut-on
envoyer au GPU les plans YUV tels quels (NV12, YUV420P, 8 ou 10 bits) et faire la conversion en
RGB dans un shader ?

## 1. Le rendu actuel : eframe en OpenGL (glow), pas wgpu

- `Cargo.toml` : `eframe = { version = "0.33", features = [...] }` **sans** `default-features = false` :
  les fonctions par défaut d'eframe 0.33 incluent `glow`, et `wgpu` n'est pas demandé.
  `cargo tree -i egui_glow` → `egui_glow 0.33.3 ← eframe ← rmplayer` ; `cargo tree -i wgpu` → rien
  (wgpu figure dans `Cargo.lock` mais n'est pas compilé). `NativeOptions` garde `..Default::default()`,
  donc `Renderer::Glow`. Le commentaire de tête de `src/main.rs` (« wgpu/Vulkan pour le rendu GPU »)
  est inexact.
- **Ce que glow permet, sans changer de moteur** (vérifié dans `egui_glow-0.33.3/src/painter.rs`) :
  - `egui::PaintCallback` + `egui_glow::CallbackFn::new(|info, painter| …)`, qui donne
    `painter.gl()` : un `glow::Context` dans lequel on peut créer trois textures (Y en `R8`, UV en
    `RG8` pour NV12, ou U et V en `R8` pour YUV420P ; `R16` pour P010/10 bits), les remplir par
    `glTexSubImage2D` et dessiner un quadrilatère avec un petit shader GLSL ES 3.0 ;
  - ou mieux, `Painter::register_native_texture` / `replace_native_texture` : on rend le YUV dans
    une texture RGBA **GPU** (FBO) et egui l'affiche comme aujourd'hui (`ui.image`, UV, zoom), avec
    les sous-titres et l'OSD peints par-dessus sans aucun changement. `Frame::gl()` donne le contexte
    côté `update()` (`eframe-0.33.3/src/epi.rs:749`).
  - La matrice et la plage existent déjà : `config_video.color_matrix` / `color_range` sont résolus
    en `sws_setColorspaceDetails` (`src/player.rs`, ~l. 7525). Le shader en prendrait les mêmes
    valeurs (BT.601, BT.709, BT.2020 non constant ; plage limitée 16–235/240 ou complète).
- **Basculer en wgpu** : avantages — un seul moteur avec libplacebo (Vulkan), import dmabuf plus
  naturel côté Vulkan, piste vers une surface 10 bits. Risques — c'est changer la couche d'affichage
  entière (fenêtres détachables, icône, captures, `audit-ui`), un comportement différent sous Xvfb
  (les bancs tournent avec llvmpipe ; Vulkan logiciel = lavapipe, non vérifié ici), et winit 0.30
  n'a de toute façon **aucune** API de couleur (`docs/HDR.md`) : wgpu seul n'apporte pas le HDR.
  **Conclusion : rester en glow.**

## 2. Ce qui suppose aujourd'hui une image RGBA sur le CPU

| Usage | Où | Avec un affichage YUV |
|---|---|---|
| Filtres d'image (luminosité, contraste, saturation, gamma = `eq` ; `hue` ; `colorlevels` ; `gblur` ; `unsharp` ; `crop` = rogner/zoom/glisser ; désentrelacement) | graphe avfilter **avant** `sws_scale` (`src/player.rs` ~l. 5520-5600) | inchangés : ils travaillent sur l'image décodée. Mais **le format de sortie du graphe varie** (`colorlevels` sort du RGB) : le chemin YUV doit accepter ce qu'il reçoit et retomber sur l'actuel sinon |
| Shaders de pixels (format mpv) | `libplacebo=custom_shader_path=…:format=rgba` (`src/shaders.rs`, `player.rs` ~l. 1126) | sortie **RGBA** : à garder sur le chemin RGBA (ou ajouter une texture RGBA « passe-plat ») |
| HDR → SDR | GPU : `libplacebo … format=yuv420p` + tramage (`hdr.rs` ~l. 510) ; repli CPU `zscale`+`tonemap` | l'étage GPU sort déjà du **YUV 8 bits tramé** : compatible tel quel |
| Sous-titres texte, ASS, images (PGS/DVD), OSD | peints par egui **par-dessus** le rectangle de l'image (`draw_subtitles`, `draw_bitmap_subtitle`) | inchangés (aucun accès aux pixels vidéo) |
| Capture « image affichée » | `self.renderer.image()` → octets RGBA (`take_screenshot`, `ui.rs` ~l. 1160) | plus d'image CPU : relire la texture RGBA du FBO (`glReadPixels`), ou convertir une fois par `sws_scale` à la demande |
| Capture « taille native », vignettes | décodeur autonome `vignettes::extraire` | inchangés |
| Détection des bandes noires, `--dump-frame`, `--bench` | `dump_frame_at` → `scale_frame_to_rgba` | garder ce chemin RGBA (ponctuel, non affiché) |
| Bancs qui mesurent des pixels | 31 scripts importent PIL/numpy ; 12 utilisent `--dump-frame` (dont `verif-couleur`, `verif-filtres`, `verif-hdr`, `verif-cadrage`, `verif-shaders`) | `--dump-frame` ne change pas ; ceux qui lisent la **capture affichée** verront l'arrondi du shader (±1-2 niveaux) au lieu de celui de swscale : seuils à revoir |

Pièges de `docs/AVANCEMENT.md` qui s'appliquent : **piège 1** — les descripteurs DRM/VA-API
(`AVDRMFrameDescriptor`, `AVHWFramesContext`) viennent de `ffmpeg_sys_next`, jamais redéfinis à la
main ; **piège 4** — le rappel de dessin tourne dans le fil d'interface : rien de bloquant, en
particulier pas le verrou du lecteur (**piège 141** : il est déjà tenu pendant `update()`), on ne
lui passe que l'image prise dans la file.

## 3. Gain attendu, mesuré

**Octets par image** (texture à téléverser, puis copie dans la file d'images prêtes) :

| | RGBA (4 o/px) | NV12 / YUV420P (1,5 o/px) | P010 (3 o/px) |
|---|---|---|---|
| 1080p | 8,3 Mo — 199 Mo/s à 24 i/s | 3,1 Mo — 75 Mo/s | 6,2 Mo |
| 4K | 33,2 Mo — 796 Mo/s | 12,4 Mo — 299 Mo/s | 24,9 Mo |

**Coût de `sws_scale`.** Profil de `rmplayer --bench 150 --bench-taille 0x0` (VA-API, taille
native, `perf record`) : **libswscale = 91 % du CPU** en 1080p comme en 4K. Débit mesuré
(`--bench 200`, VA-API) : 1080p natif 11,5 ms/image (87 i/s) ; **4K natif 47,1 ms/image (21 i/s,
sous les 24 i/s du film)** ; 4K réduit à 1280×720 par `scale_vaapi` 17,8 ms/image.

**Découverte en chemin : `SWS_ACCURATE_RND` coûte un facteur 10.** `scaling_flags()` l'ajoute
toujours. Mesure isolée (`ffmpeg -benchmark -threads 1 -filter_threads 1 … -vf <filtre> -f null -`,
temps CPU moins celui du décodage seul, par image) :

| Conversion → RGBA | avec `accurate_rnd` | sans |
|---|---|---|
| 1080p, même taille | 9,2 ms | **0,7 ms** |
| 4K, même taille | 36,6 ms | **3,4 ms** |
| 1080p → 720p Lanczos | 8,3 ms | 3,6 ms |
| 4K → 720p Lanczos | 16,3 ms | 8,0 ms |

Le drapeau désactive les conversions SIMD de swscale. Le shader supprimerait ces 0,7 à 37 ms en
entier, mais l'essentiel s'obtient déjà en retirant le drapeau là où il n'y a pas de réduction
(écart d'arrondi à mesurer : ±1 niveau attendu).

## 4. Au-delà : dmabuf VA-API → EGLImage

Avec VA-API, l'image est déjà dans le GPU. Aujourd'hui elle est **rapatriée** (`av_hwframe_transfer_data`
ou `scale_vaapi` + `hwdownload`, ~l. 6954), convertie par le CPU, puis **renvoyée** au GPU.
L'étape ultime : `av_hwframe_map(… AV_PIX_FMT_DRM_PRIME)` → descripteur dmabuf →
`eglCreateImageKHR(EGL_LINUX_DMA_BUF_EXT)` par plan → `glEGLImageTargetTexture2DOES`, sans aucune
copie. Conditions : accès à l'`EGLDisplay` d'eframe (glutin le possède ; egui_glow ne l'expose pas —
à vérifier, sinon `eglGetCurrentDisplay` dans le rappel), extensions `EGL_EXT_image_dma_buf_import`
(+ `_modifiers`) présentes sous Wayland/Mesa mais **pas sous Xvfb** (GLX/llvmpipe) : les bancs
devront garder le chemin avec rapatriement. Tout filtre CPU impose de toute façon le rapatriement.

**Pourquoi ETAT-COURT le liait au HDR** : `docs/OPTIMISATION.md` (chantier 5) chiffrait le gain à
« ~5 ms de copie et de téléversement » et le classait « très lourd » ; ETAT-COURT en concluait qu'il
« n'a de sens qu'avec une surface capable de HDR », parce que le **passthrough** HDR exige de ne pas
convertir sur le CPU. Les mesures ci-dessus changent ce jugement : en SDR, la conversion coûte
jusqu'à 37 ms/image en 4K, bien plus que les 5 ms supposés. Le chemin YUV vaut donc pour lui-même ;
le HDR reste bloqué par winit, pas par l'affichage.

## 5. Recommandation et étapes vérifiables

**Recommandation : rester en glow, procéder par étapes, la première ne touchant pas l'affichage.**

0. **Retirer `SWS_ACCURATE_RND` quand la taille ne change pas — FAIT (2026-12-13).**
   `arrondi_precis()` (`src/player.rs`) garde le drapeau dans trois cas : **redimensionnement**
   (qualité de la méthode choisie, Lanczos etc., inchangée : image identique au bit près),
   **étage HDR ou tramage** (`libplacebo`, `zscale` dans la chaîne) et **source de plus de 8 bits**.
   Sans ces deux exceptions, `verif-hdr` §7 échouait : la conversion rapide ajoute ±1 niveau
   d'arrondi et la part de sauts du dégradé non tramé montait de 9,8 à 13,8 % (le rapport
   tramé/non tramé tombait à 2,75 pour un seuil de 3). Le drapeau fait partie de la signature du
   contexte swscale (`scale_precis`) : il est recréé quand on passe d'un cas à l'autre.
   - **Mesure** (`--bench 150 --bench-taille 0x0`, minimum de 3 passes, contre `04d39b6`) :
     1080p natif VA-API 11,4 → **5,5 ms/image**, logiciel 12,0 → **3,6** ; 4K natif VA-API
     47,0 → **23,0** (21 → 43 i/s, au-dessus des 24 i/s du film), logiciel 57,4 → **10,0**.
   - **Écart de pixels** (`--dump-frame 5000`, même image) : VA-API (NV12) moyenne 0,07 à
     0,39/255 par canal, maximum 10 ; logiciel (yuv420p) moyenne 0,5 à 0,7/255, maximum 97 sur les
     bords colorés nets, où la nouvelle image est **plus proche** de l'original (mire 4K : écart
     maximal à la source 98 → 55). yuv444p et cas redimensionnés : identiques. Invisible en moyenne
     (< 2/255).
   - **Bancs** : `verif-hdr` 36/36, `verif-capture` 9/9, `verif-filtres` 20/20,
     `verif-saut-pause` 5/5, `verif-fenetre` 9/9. `verif-hdr` §12c compte désormais les refus
     **par ouverture du média** : le clip 4K de 2 s finissait dans les 5 s du banc et la lecture
     continue le rouvrait (second refus, légitime). Aucun seuil n'a été baissé.
1. **Chemin YUV 8 bits (NV12, YUV420P, YUVJ420P) en glow — FAIT (2026-12-13).**
   - **Conception** : `VideoFrame.data` est un `ContenuImage` (`Rgba(Vec<Color32>)` ou
     `Yuv(ImageYuv)` : plans compacts, matrice `SWS_CS_*`, plage) ; `octets()` reste le seul calcul
     de taille pour le plafond de la file. `chemin_yuv()` (`src/player.rs`) choisit par image : réglage
     `video.rendu_yuv` (défaut oui) ET convertisseur OpenGL prêt, **aucun filtre CPU**, **aucun
     redimensionnement CPU** (la réduction `scale_vaapi` est permise), format 8 bits 4:2:0. Sinon
     swscale comme avant (filtres, shaders, HDR, 10 bits, réduction CPU). `src/rendu_yuv.rs` téléverse
     les plans (`R8`/`RG8`), convertit dans un FBO (matrice et plage calculées sur le CPU, mêmes valeurs
     que swscale) et la texture est enregistrée une fois par `Frame::register_native_glow_texture` :
     egui l'affiche comme avant (sous-titres, OSD, glisser inchangés). `--dump-frame`, `--bench`, la
     détection des bandes noires et les vignettes restent en RGBA (`dump_frame_at` coupe le chemin
     YUV). La capture « affichée » relit le FBO (`glReadPixels`).
   - **Banc `verif-rendu-yuv`** 9/9 : BT.709 limitée, BT.601 limitée, BT.709 complète (YUVJ420P) et
     NV12 (VA-API), chacun réglage actif/coupé, écart moyen à l'écran **0,76 à 1,28/255** ; bascule par
     le miroir (filtre CPU → RGBA, image retournée ; retiré → YUV) ; fenêtre réduite (RGBA) puis rendue
     (YUV, même image) ; saut en pause ; capture identique au chemin RGBA (écart 1,40/255).
     Bancs existants : `verif-capture` 9/9, `verif-filtres` 20/20, `verif-saut-pause` 5/5 (qui passe
     désormais par le chemin YUV), `verif-fenetre` 9/9, `verif-hdr` 36/36.
   - **Mesure** (lecture réelle sous Xvfb, fenêtre 3840×2160, VA-API, temps CPU sur 15 s, 2 passes,
     contre `d735e33`) : 1080p — fil de décodage **3,57 → 1,03 s** (−71 %), fil d'interface 1,18 →
     1,02 s ; 4K réduite à 3772×2122 par `scale_vaapi` — décodage **6,83 → 2,67 s** (−61 %),
     interface 1,51 → 1,16 s. Octets envoyés au GPU par image : 1080p 8,3 → **3,1 Mo**, 3772×2122
     32,0 → **12,0 Mo**. En décodage logiciel, le gain est faible (1080p : 2,40 → 2,19 s, le décodage
     domine) et la 4K logicielle affichée plus petite que la source reste en RGBA (réduction CPU).
2. **10 bits (P010 / YUV420P10) en `R16` avec tramage dans le shader — FAIT (2026-12-13).**
   - **Conception** : `FormatYuv` gagne `Yuv420p10` (10 bits de poids faible) et `P010` (poids
     fort), plans en mots de 16 bits ; `ImageYuv.tramage` porte la méthode. Le plan HDR dit s'il ne
     fait **que** tramer (`hdr::Plan::tramage_seul` : SDR 10 bits, moteur GPU, ni conversion tonale
     ni débanding) ; si la chaîne se réduit à cet étage, `scale_frame_to_rgba` le saute
     (`tramage_par_le_shader`) et le rétablit si l'image ne peut finalement pas prendre le chemin
     YUV (réduction CPU, format inattendu) : le tramage n'est jamais perdu. La réduction
     `scale_vaapi` d'une source P010 sort alors en `p010` (et non `nv12`, qui aurait ramené le
     pilote à 8 bits sans tramage). HDR PQ/HLG, débanding GPU, shaders et filtres gardent l'ancien
     chemin. Le réglage existant « Tramage 10 → 8 bits » (`hdr.dither`) est respecté tel quel :
     bruit bleu (motif 64×64 « void-and-cluster », calculé à la création dans un fil à part),
     ordonné (Bayer 16×16), blanc (64×64), aucun ; mode « jamais » = aucun tramage. Dans le shader :
     `rvb += (seuil − 0,5)/255` avant l'écriture en RGBA8, soit `floor(x·255 + seuil)`. Aucun
     nouveau réglage.
   - **Disponibilité de `R16`** : au cœur d'OpenGL 3.0, extension `GL_EXT_texture_norm16` en
     GLES 3.x (`r16_permis`), puis conversion d'essai de deux pixels 10 bits (YUV420P10 et P010)
     relue et comparée à la référence (±2) : sans cela le lecteur reçoit `dix_bits = false` et les
     sources 10 bits restent en RGBA, sans planter. Sous Xvfb (llvmpipe, OpenGL 4.5) : disponible.
   - **Normalisation** : échantillon × `echelle` = valeur / (255·2^(bits−8)), si bien que 64/940
     (10 bits limitée) tombent sur 16/235 comme dans swscale ; plage complète : blanc = 1023.
   - **Banc `verif-rendu-yuv`** 14/14 (sections 9 à 13 nouvelles), dégradé 10 bits Y 300→500 :
     YUV420P10 (FFV1, logiciel) et P010 (HEVC Main10, VA-API) : chemin 10 bits + bruit bleu du
     shader si actif, RGBA si coupé, écart moyen à l'écran **1,82/255** ; part de sauts du dégradé :
     aucun **9,1 %**, bruit bleu **41,7 %**, ordonné **50,1 %** (chemin RGBA libplacebo : 54,5 %),
     niveau moyen inchangé (97,63) ; bascule par le miroir (RGBA puis retour au 10 bits, écart 0,00) ;
     capture identique au chemin RGBA (1,90/255).
   - **Écart trouvé en chemin (non corrigé, antérieur)** : sur ce dégradé, le chemin RGBA du
     lecteur donne une luminance moyenne de **96,0** (avec ou sans libplacebo), le shader **97,63**,
     et `ffmpeg -vf scale=in_range=tv:out_range=pc…` comme `zscale` donnent **97,63** : c'est la
     conversion swscale 10 bits du lecteur qui est basse d'~1,6 niveau, pas le shader. C'est
     l'essentiel de l'écart de 1,82/255. **Corrigé ensuite** (branche `affichage/teinte-10bits`) :
     ni la plage ni la matrice n'étaient en cause, mais le chemin « par tables » de swscale (Y
     ramené à un indice 8 bits, tables arrondies par défaut), pris dès que le convertisseur SIMD ne
     s'applique pas (10 bits, P010, NV12, redimensionnement, `SWS_ACCURATE_RND`). Mesuré sur un
     dégradé BT.709 limitée → RGBA : écart moyen −1,62 (10 bits, pire −2,57), −1,77 (8 bits avec
     `SWS_ACCURATE_RND`), −0,48 (8 bits même taille, SIMD) ; avec `SWS_FULL_CHR_H_INT` : +0,006,
     pire 0,50, comme le shader. Coût sur le chemin par tables ~2,2× (1080p 10 bits 3,6 → 8,0
     ms/image, P010 4,6 → 10,1, 4K 14,4 → 31,5 ; 8 bits même taille inchangé, 0,47). Option
     retenue par Blaise (« C ») : `SWS_FULL_CHR_H_INT` pour les seules sources d'origine de plus
     de 8 bits en SDR (`chroma_pleine`, y compris après l'étage de tramage libplacebo qui rend du
     8 bits) ; la sortie de l'étage HDR (PQ/HLG) et une source 8 bits redimensionnée par le CPU
     restent ~1,7 niveau sous la formule, à leur vitesse d'avant. Tests
     `le_chemin_rgba_*`, banc `verif-rendu-yuv` §14.
   - **Mesure** (`/media/blaise/LINUX_DATA/tmp/yuv10/mesure.sh` : lecture sous Xvfb, fenêtre
     3840×2160, temps CPU sur 15 s, moyenne de 2 passes, contre `cb5944a`, réglages par défaut donc
     bruit bleu) :

     | Clip HEVC Main10 | fil de décodage | fil d'interface | octets/image |
     |---|---|---|---|
     | 1080p VA-API (P010) | 5,53 → **1,39 s** (−75 %) | 0,97 → 1,08 s | 8,3 → **6,2 Mo** |
     | 4K VA-API (P010) | 13,05 → **6,79 s** (−48 %) | 0,64 → 1,45 s | 33,2 → **24,9 Mo** |
     | 1080p logiciel (YUV420P10) | 7,98 → **4,44 s** (−44 %) | 0,94 → 1,07 s | 8,3 → **6,2 Mo** |

     Avant, la 4K saturait presque le fil de décodage (13 s sur 15 : rapatriement P010, étage
     libplacebo, swscale) ; après, plus d'images atteignent l'interface, d'où son temps en hausse.
     Le temps total du processus n'est pas représentatif sous Xvfb : OpenGL y est logiciel
     (llvmpipe, ~180 s de CPU sur 15 s dans les deux cas), la conversion du shader y est donc
     faite par le CPU ; sur le bureau réel elle revient au GPU.
   - **Bancs** : `verif-capture` 9/9, `verif-filtres` 20/20, `verif-saut-pause` 5/5,
     `verif-fenetre` 9/9, `verif-hdr` 36/36 dont §7 inchangé (`--dump-frame`, donc chemin RGBA :
     9,8 % → 35,5 % de sauts, rapport 3,6 comme avant), `audit-menus` 31/31 ; 245 tests unitaires.
     Aucun seuil touché. Piège rencontré : lancés depuis une session Wayland, les bancs ouvrent la
     fenêtre sur le bureau réel et capturent un Xvfb noir ; les lancer avec
     `env -u WAYLAND_DISPLAY XDG_SESSION_TYPE=x11` (et un `python3` qui a numpy/PIL).
3. **dmabuf → EGLImage, sans aucune copie par le processeur — FAIT (2026-12-13)**, derrière le
   réglage `video.affichage_dmabuf` (**défaut : oui** depuis l'essai concluant sur le bureau réel
   du 2026-12-13 ; une configuration sans le champ prend ce défaut, un `false` explicite est
   respecté), case « Affichage sans copie (dmabuf) » des préférences vidéo, effective au média
   suivant. Le repli automatique (pas d'EGL, import refusé, première image différente de la copie)
   est inchangé.
   - **Sonde de faisabilité.** eframe 0.33 crée son contexte par glutin avec
     `ApiPreference::FallbackEgl` (`eframe-0.33.3/src/native/glow_integration.rs:968`) :
     `glutin-winit` le traduit en **EGL seul sous Wayland** et en `GlxThenEgl` sous X11, donc **GLX
     sous Xvfb**. egui_glow n'expose pas l'`EGLDisplay`, mais le contexte est courant pendant
     `update()` : `eglGetCurrentDisplay()` (libEGL ouverte par `libloading`, la même que celle de
     glutin) le donne sous Wayland et rend `EGL_NO_DISPLAY` sous GLX. Machine de mesure (Radeon
     RX 6700 XT, Mesa 25.3.6, radeonsi) : `eglinfo` liste `EGL_EXT_image_dma_buf_import`,
     `_modifiers` et `GL_OES_EGL_image` sur les plateformes Wayland, X11 et sans surface ; la sonde
     du lecteur, lancée dans un KWin Wayland virtuel, journalise « EGL 1.5 Mesa Project,
     EGL_EXT_image_dma_buf_import oui, _modifiers oui, GL_OES_EGL_image oui → import disponible »,
     et sous Xvfb « contexte non EGL (GLX) → indisponible ». FFmpeg 7.1 : le décodeur rend des
     images `AV_PIX_FMT_VAAPI` avec un `hw_frames_ctx` (surfaces NV12 en 8 bits, P010 en 10 bits) ;
     `av_hwframe_map(… AV_PIX_FMT_DRM_PRIME, READ)` les exporte par `vaExportSurfaceHandle` en
     **couches séparées** (`R8` + `GR88`, ou `R16` + `GR1616`), après `vaSyncSurface`.
   - **Conception.** `ContenuImage::Dmabuf(ImageDmabuf)` : paramètres de couleur d'une
     `ImageYuv` et un `CadreDrm` (l'`AVFrame` DRM, qui référence la surface : tant qu'il vit, le
     décodeur ne la réutilise pas ; le libérer ferme les fd). `VideoFrame::octets()` vaut 0 pour
     ces images : la file reste bornée par `IMAGES_PRETES_MAX`. Choix par image dans
     `scale_frame_to_rgba` (`player.rs`) : réglage ET importeur prêt, surface NV12 (ou P010 si le
     10 bits est permis), **aucun filtre CPU** — sinon rapatriement comme avant. Réduction et
     désentrelacement par le GPU : voir « Surface réduite » ci-dessous.
     Au plus 3 images dmabuf en file (`permis_dmabuf` : pendant l'alimentation du son la file peut
     monter à 24 images, les suivantes sont rapatriées), et la réserve VA-API, de taille fixe, est
     agrandie de `SURFACES_DMABUF` = 6 (`extra_hw_frames`) à l'ouverture du décodeur.
     `src/rendu_dmabuf.rs` importe chaque plan en `EGLImage` (modificateur transmis s'il est
     explicite), l'attache à une texture (`glEGLImageTargetTexture2DOES`) et **le shader YUV
     existant** convertit (même matrice, plage, tramage). Après le dessin, `glFenceSync` ; l'image
     précédente et ses `EGLImage` ne sont libérées qu'à l'import suivant, barrière franchie
     (`glClientWaitSync`, 100 ms au plus) : une surface n'est jamais rendue au décodeur pendant que
     le GPU la lit.
   - **Repli, jamais d'image noire.** La sonde est faite une fois, journalisée. La **première
     image de chaque format et taille** arrive avec sa copie rapatriée : l'interface convertit les
     deux et compare ; écart moyen ≥ 2/255 ou plus de 0,1 % de pixels à plus de 8 niveaux → refus,
     la copie est affichée et l'affichage dmabuf est coupé pour la session. Tout échec
     (`av_hwframe_map`, descripteur inattendu, `eglCreateImageKHR`, erreur GL) est journalisé une
     fois et ramène au rapatriement ; une image dmabuf qui ne peut pas être montrée laisse l'image
     précédente à l'écran. `--dump-frame`, `--bench`, vignettes et bandes noires restent en RGBA ; la
     capture « image affichée » relit la texture convertie, comme à l'étape 1.
   - **Banc `verif-dmabuf`** 10/10. Il lance un **KWin Wayland virtuel** (`kwin_wayland --virtual`,
     bus D-Bus privé, aucun écran) : vrai client Wayland/EGL sur la carte, sans fenêtre sur le
     bureau. Faute d'outil d'envoi de touches sous Wayland, les actions passent par
     `RMPLAYER_BANC_SCENARIO="ms:action,…"` (identifiants des raccourcis) ; les pannes sont simulées
     par `RMPLAYER_BANC_DMABUF=refus-import|image-fausse`. Contrôles : sous Xvfb, sonde « non EGL » et
     rapatriement ; sous Wayland, première image vérifiée (**écart 0,000/255** avec la copie) ;
     capture affichée dmabuf contre réglage coupé **0,000/255** en NV12 et en P010 (tramage bruit
     bleu identique) ; bascule par le miroir (RGBA, image retournée, puis retour au dmabuf, écart 0) ;
     saut en pause (l'image suit, toujours en dmabuf) ; fenêtre réduite (réduction `scale_vaapi` et
     rapatriement) ↔ plein écran (dmabuf, capture identique à la référence) ; refus d'import simulé
     en cours de lecture (un seul message, retour au rapatriement, image intacte, sortie propre) ;
     image fausse à la vérification (refus, la copie est affichée) ; 20 s de 1080p : ~530 images
     importées, aucune barrière dépassée ni erreur de surface. Hors banc, mire 1080p et 4K (NV12) et
     1080p P010 : captures **identiques au bit près** (écart maximal 0).
   - **Mesure** (`/media/blaise/LINUX_DATA/tmp/dmabuf/mesure.sh` : KWin virtuel, lecture plein
     écran sans réduction, temps CPU par fil sur 15 s, 2 passes ; contre le rendu YUV de l'étape 2,
     même binaire, réglage coupé) :

     | Clip (VA-API) | fil de décodage | fil d'interface | processus | octets copiés/image |
     |---|---|---|---|---|
     | H.264 1080p (NV12) | 0,43 → **0,05 s** | 0,18 → 0,11 s | 0,68 → **0,19 s** | 3,1 + 3,1 Mo → **0** |
     | H.264 4K (NV12) | 3,35 → **0,10 s** | 0,46 → 0,10 s | 3,88 → **0,24 s** | 12,4 + 12,4 Mo → **0** |
     | HEVC Main10 4K (P010) | 9,48 → **0,11 s** | 0,93 → 0,10 s | 10,47 → **0,23 s** | 24,9 + 24,9 Mo → **0** |

     « Octets copiés » : rapatriement (VRAM → mémoire) puis téléversement (mémoire → texture) ;
     en dmabuf, seule la première image de chaque format et taille est rapatriée (vérification).
     Cadence tenue : 311 images importées en 13 s de 4K à 24 i/s (NV12 comme P010), 528 en 22 s
     de 1080p. Ici le rendu OpenGL est fait par la vraie carte (radeonsi), donc le temps du
     processus est représentatif, contrairement aux mesures sous Xvfb (llvmpipe) des étapes 1 et 2.
     Le rapatriement d'une surface 4K P010 (lecture de mémoire vidéo non cachée) coûtait à lui seul
     ~60 % d'un cœur.
   - **Essai sur le bureau réel** (un seul, bref, fenêtre 640×360 fermée par `timeout`) : sonde
     « import disponible » et première image vérifiée sur l'`EGLDisplay` de la vraie session
     (**écart 0,000/255** avec la copie, même relecture que la capture « image affichée ») ; mais la
     session était verrouillée (`LockedHint=yes`), le compositeur n'envoyait plus de rappels
     d'image, la lecture s'est figée après les premières images (chemin dmabuf **et** rapatriement :
     propre à l'écran verrouillé) et aucune capture n'a été prise. Une seule image vérifiée et rien
     de présenté à l'écran : **le réglage reste à non**.

   - **Bancs existants** (réglage par défaut, Xvfb, `env -u WAYLAND_DISPLAY`) : `verif-rendu-yuv`
     14/14, `verif-capture` 9/9, `verif-filtres` 20/20, `verif-saut-pause` 5/5, `audit-menus` 31/31,
     251 tests unitaires. `verif-fenetre` 7/9 et `verif-hdr` 33/36 : **mêmes échecs avec le binaire
     de `df0d452`** dans le même environnement (session verrouillée : EDID illisible ; fenêtre Xvfb
     placée hors écran), donc sans rapport avec ce changement. Piège rencontré : le `ffmpeg` de
     linuxbrew, premier dans le `PATH`, ne connaît pas `-vaapi_device` ; `verif-rendu-yuv` §10 ne
     fabrique alors pas son clip P010 (passé avec `/usr/bin` en tête du `PATH`). Aucun seuil touché.
   - **Ce qui reste à faire.** (a) **Banc sur le vrai bureau** avant de passer le réglage à oui :
     le KWin virtuel prouve l'import, la synchronisation et l'image (captures identiques), mais pas
     la présentation par le compositeur réel. (b) La réduction `scale_vaapi` (fenêtre plus petite
     que la vidéo) rapatrie encore : sa sortie est une surface VA-API, exportable de la même façon
     (gain attendu surtout en 4K affichée en fenêtre) — **fait**, voir ci-dessous. (c) Activer le réglage en cours de lecture
     ne prend effet qu'au média suivant (réserve de surfaces fixée à l'ouverture).

   - **Surface réduite, sans rapatriement non plus** (branche `affichage/dmabuf-reduit`). Le cas
     le plus courant — vidéo 1080p ou 4K dans une fenêtre plus petite — passait par
     `buffer → scale_vaapi → hwdownload → format` puis par le téléversement. Désormais, quand
     l'affichage dmabuf est actif pour le flux (`dmabuf_actif` : réglage, rendu YUV et importeur
     EGL prêts, décodeur ouvert avec sa réserve, aucun export refusé), le graphe **s'arrête après
     `scale_vaapi`** (`description_chaine_gpu(…, surface = true)`) et rend une surface VA-API
     réduite, exportée par le même `exporter_dmabuf`. Points de conception :
     - **Un seul graphe pour les deux sorties.** L'image qui dépasse le quota de la file
       (`permis_dmabuf` : 3 images dmabuf au plus) n'impose pas un autre graphe : la même surface
       est rapatriée à la main (`av_hwframe_transfer_data` + `av_frame_copy_props`, l'équivalent
       de `hwdownload`). Le mode entre dans la signature du graphe (`surface`/`rapatriement`) :
       un refus d'import ou d'export reconstruit une fois avec `hwdownload`.
     - **Réserve de sortie.** La sortie de `scale_vaapi` vient d'une réserve VA-API de taille
       fixe (4 surfaces, `ff_filter_init_hw_frames`) ; `extra_hw_frames = SURFACES_DMABUF` (6) est
       posé sur le filtre avant `avfilter_graph_config` (refus du graphe s'il est introuvable).
       L'image exportée référence sa surface (`av_hwframe_map`) ; la référence de la sortie du
       puits est rendue aussitôt. À chaque changement de taille, l'ancien graphe est libéré, mais
       sa réserve vit tant qu'une image exportée la référence (compteur de `hw_frames_ctx`) :
       aucune surface n'est rendue pendant que le GPU la lit, aucune ne fuit.
     - **Vérification par taille.** La taille de sortie suit la fenêtre : la copie de
       vérification est jointe à la première image de **chaque** (format, taille). Les deux côtés
       gardent un ensemble borné (`SignaturesDmabuf`, 16 entrées, la plus ancienne oubliée) au lieu
       d'une seule signature : revenir à une taille déjà vue (fenêtre ↔ plein écran) ne refait ni
       copie ni comparaison. Même seuil qu'avant (< 2/255 et < 0,1 % de pixels à plus de 8 niveaux).
     - **Désentrelacement.** `deinterlace_vaapi` est dans le même graphe, avant `scale_vaapi` :
       une source entrelacée désentrelacée par le GPU est désormais exportée elle aussi (même à
       taille native, `scale_vaapi` à l'identité).
     - **Couleur et tramage** : balises de l'image d'origine (`couleur_effective`), tramage du
       shader pour une sortie P010, comme pour la surface rapatriée.
     - **Banc** : `RMPLAYER_BANC_TAILLES="ms:LxH,…"` (banc seulement) impose des tailles de fenêtre
       pendant la lecture (`ViewportCommand::InnerSize`) ; le lanceur du banc relève toutes les
       0,5 s les descripteurs de fichier du processus et le temps CPU de chaque fil.
     - **Banc `verif-dmabuf` 15/15** (KWin virtuel ; nouvelles sections 10 à 15, section 6 récrite) :
       fenêtre ↔ plein écran ↔ fenêtre en 1080p, **trois captures identiques** au réglage coupé
       (0,000/255), aucun rapatriement ; redimensionnement pendant la lecture (10 tailles, 7
       distinctes) : chaque taille vérifiée **une seule fois**, retours sans revérification,
       **31 descripteurs de fichier du début à la fin** (aucune fuite de dmabuf), capture finale
       identique ; saut en pause en fenêtre réduite (l'image suit, toujours en dmabuf réduit) ;
       repli forcé en fenêtre réduite (un message, rapatriement, image intacte) ; **4K HEVC**
       3840×2160 → 1212×682 en dmabuf, capture identique (0,000) ; **1080i** désentrelacé par
       `deinterlace_vaapi` puis exporté, capture identique (0,000). Pièges : une mire 1080i en
       mouvement donnait 6,8/255 d'écart entre les deux lancements — la pause tombait sur deux
       images différentes (2920 contre 2960 ms) ; la mire est donc fixe (champs pair et impair
       distincts). Modifier le script pendant qu'il tourne le casse (bash le lit au fil de l'eau).
     - **Mesure** (section 15 : KWin virtuel, fenêtre d'image 1212×682, temps CPU par fil entre
       4 et 12 s de lecture, réglage coupé = chemin d'avant, même binaire) :

       | Source (VA-API) | fil de décodage | fil d'interface | processus | octets copiés/image |
       |---|---|---|---|---|
       | H.264 1080p (NV12) | 1,0 → **0,4 %** | 1,0 → 1,0 % | 2,3 → **1,8 %** | 3 × 1 210 Kio → **0** |
       | HEVC 4K (NV12) | 1,3 → **0,4 %** | 1,2 → 0,9 % | 2,9 → **1,7 %** | 3 × 1 210 Kio → **0** |

       « Octets copiés » : rapatriement de la surface réduite, copie des plans, téléversement
       (calculés sur la taille de sortie ; en dmabuf, seule la première image de chaque taille
       est copiée, pour la vérification). Les pourcentages sont faibles dans les deux cas parce
       que la réduction se faisait déjà dans le GPU : le gain porte sur les 3,5 Mo par image (soit
       ~85 Mo/s à 24 i/s) qui ne traversent plus la mémoire, et sur le fil de décodage (÷ 2,5 à 3).
     - **Autres bancs** (Xvfb privé, `env -u WAYLAND_DISPLAY`, `/usr/bin` en tête du `PATH`,
       copies pointant sur cette copie de travail) : `verif-rendu-yuv` 14/14, `verif-capture` 9/9,
       `verif-filtres` 20/20, `verif-saut-pause` 5/5, `audit-menus` 31/31, 255 tests unitaires,
       compilation sans avertissement. Aucun seuil changé ; le réglage par défaut est inchangé.

Chaque étape garde l'ancien chemin derrière un réglage (`video.rendu_yuv`), pour comparer et
revenir en arrière.
