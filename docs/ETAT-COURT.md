# ETAT-COURT — fiche de reprise

**À lire en premier, et c'est tout.** Une page suffit pour reprendre le projet sans relire
les longs documents. Le bloc ci-dessous est **mesuré** (régénéré par `tools/etat-court.sh`) ;
le reste est du jugement, écrit à la main et tenu à jour à chaque session.

<!-- AUTO:debut — bloc régénéré par tools/etat-court.sh, ne pas éditer à la main -->
```
Généré le            2026-12-13 20:17
Code                 37985 lignes, 34 modules (src/)
Bancs de contrôle    51 (tools/tout-verifier.sh)
Dernière suite       2026-10-25 23:15 — 785 contrôles, 0 échec(s), 50 bancs
Tests unitaires      261 (cargo test --release)
Avertissements       0 (cargo build --release)
Dernière archive     rmplayer-2026-10-25-session37c.tar.gz — 115 fichiers, 713 Ko
FFmpeg               7.1.3 (/opt/ffmpeg-7.1)
  AV1 logiciel       oui (libdav1d)
  scale_vaapi        oui
  deinterlace_vaapi  oui
  HDR (libplacebo)   oui (Vulkan)
```
<!-- AUTO:fin -->
> ### Session 38 (12-13 déc. 2026) — 18 commits sur `main`
>
> - **Décodage vidéo hors du fil de l'interface** : fil `rmplayer-decodage` (un paquet à la fois,
>   audio entretenu), file d'images prêtes **bornée en octets**, images d'une génération périmée
>   jetées ; tour d'interface max pendant des sauts 2 572 → 25 ms en 4K (piège 141).
> - **Affichage sans copie** : texture envoyée **seulement à la nouvelle image** ; **rendu YUV 8/10
>   bits par shader glow** (NV12/YUV420P, P010/YUV420P10 en R16 avec tramage) ; **dmabuf VA-API →
>   EGLImage sous Wayland**, actif par défaut, aussi en fenêtre réduite (`scale_vaapi` exporté) ;
>   seuils glibc au démarrage, `SWS_ACCURATE_RND` seulement s'il sert. Réglages
>   `video.rendu_yuv`, `video.affichage_dmabuf` (repli automatique). Étude : `docs/ETUDE-RENDU-YUV.md`.
> - **Finition de l'interface** : icônes Phosphor, thème posé seulement au changement, 26
>   extensions vidéo unifiées.
> - **Refonte visuelle** (`src/style.rs`) : thème maison (bleu nuit, accent #6E9BFF), **barre de
>   lecture flottante** auto-masquée après 2,5 s (option `interface.masquage_auto_barre`),
>   accueil en carte avec 5 récents et reprise, playlist redessinée.
> - **Plein écran** : barre et playlist **en surimpression**, masquées ensemble et rendues au
>   moindre mouvement (trois sources de détection) ; barre calée sur la zone du panneau central
>   bornée à la fenêtre, paliers pour petites largeurs ; plein écran décidé par KWin adopté.
> - **`tools/audit-ui.sh`** lit les rectangles des boutons dans le journal (`kinterface`), plus
>   par pixels : 54 réussites, 0 échec.
>
> **Ce qui a été vérifié cette session, et ce qui ne l'a pas été** : build 0 avertissement,
> 261 tests unitaires, `tools/audit-ui.sh` seul, bancs de rendu (`verif-rendu-yuv`, `verif-hdr`)
> et essais en KWin Wayland isolé. **La suite complète `tools/tout-verifier.sh` n'a PAS été
> relancée depuis le 2026-10-25** (ligne « Dernière suite » du bloc ci-dessus) : à relancer
> avant d'affirmer que tout est vert.
>
> **État des fonctions (session 37)** : les lots 1 à 5 de
> `docs/PROCHAINES-FONCTIONS.md` sont faits (récents, boucle A-B, export/import, style des
> sous-titres, langues, couleur, glisser, rogner, signets, souris, décodeur, icône de
> notification, démarrage automatique, priorité, cadence) ainsi que, du lot 6, les thèmes
> externes et l'alphabet des sous-titres. **Non faits, avec la raison ligne par ligne** : C4
> (autres moniteurs, non mesurable sous Wayland), F2 (passthrough HDR), F3 (langue d'interface),
> F6, le reste de F5. Le **passthrough HDR reste inatteignable** (`docs/HDR.md`).
>
> **Disque racine** : il a été plein (100 %) le 2026-10-24 à cause d'un journal de debug Wine de
> **39,6 Go** (`~/.var/app/com.valvesoftware.Steam/steam-*.log`), pas des bancs (qui écrivent dans
> `/tmp`, en RAM). Libéré le jour même (84 %). Le fichier était supprimé mais **encore tenu ouvert
> par Kate** : l'espace ne revient qu'en fermant le processus ou en tronquant par son descripteur
> (`: > /proc/<pid>/fd/<n>`). Symptôme à reconnaître : cargo affiche « failed to save last-use data »
> et la ligne « Avertissements » de la fiche compte 1 à tort.


## Le projet en trois lignes

Lecteur vidéo **Rust + egui** (Linux), sans dépendance à un lecteur externe : FFmpeg lie
directement (`ffmpeg-sys-next`, FFmpeg 7.1.3 de `/opt/ffmpeg-7.1`), audio par `cpal`,
réglages en JSON. Dépôt : `/media/blaise/LINUX_DATA/lecteur-linux`. **Contrôle de version
git depuis la session 36** (branche `main`, étiquettes `session36` = l'état à 505 contrôles,
`session36-repli-hdr` = 509 contrôles, repli HDR borné, `session37` = 629 contrôles, lots 1 à 6 + saut en pause + pistes audio, `session37c` = 678 contrôles, + sortie audio PipeWire, fenêtres détachables, renommage RMPlayer, et `session37d` = 785 contrôles, + captures, modes de lecture, enceintes, shaders de pixels, DVD ; dépôt distant : <https://github.com/77Darius77/RMPlayer>, `main` publié) ; les archives de `sauvegardes/` restent comme copies hors
dépôt (non suivies par git).

## Les trois optimisations en place (mesurées, session 31)

| Chemin | Gain | Réglage |
|---|---|---|
| Réduction d'échelle **dans le GPU** (`scale_vaapi`) | 1080p→720p : 10,85 → **6,3 ms/image (−42 %)** | `video.gpu_scaling` (défaut oui) |
| **Désentrelacement matériel** (`deinterlace_vaapi`) | 1080i→720p : 11,05 → **6,8 ms/image (−38 %)** | même drapeau + `video.deinterlace` |
| **AV1 logiciel** (`libdav1d` compilé) | AV1 lisible sans matériel, 179 i/s en 720p | automatique |

Contreparties assumées, vérifiées : le filtre du pilote est plus doux que Lanczos
(PSNR 30,7 dB) → la case à cocher rend Lanczos ; `procamp_vaapi` n'existe pas sur ce pilote
→ luminosité/contraste/saturation restent sur le CPU.

## Fait récemment (sessions 32-38)

| Chantier | Ce qui marche | Preuve |
|---|---|---|
| **Mémoire de la fenêtre** (s.32) | taille + état agrandi partout, **position sous X11** ; sous Wayland (Plasma 6.8, seule session) la position relève d'une règle KWin — `tools/regle-fenetre-kwin.sh` | `verif-fenetre` 9/9, `verif-fenetre-wayland` 12/12 |
| **Association de fichiers** (s.33) | « Ouvrir avec », menu, icône ; **instance unique** (le fichier arrive dans la fenêtre ouverte) ; `--par-defaut` sur demande | `verif-association` 38/38 |
| **Réglages** (s.34) | teinte, niveaux, adoucir (vidéo) ; interlettre et marges des sous-titres ; presets Cinéma/Podcast et équilibre de réverbération ; pause selon le focus | `verif-filtres` 20/20, `verif-soustitres` 7/7, `verif-audio` 34/34, `verif-focus` 6/6 |
| **HDR** (s.35) | conversion tonale HDR→SDR (libplacebo/Vulkan ; **repli CPU borné** si Vulkan est refusé — ≤ 1080p30 converti par le CPU, au-delà image non convertie avec avis à l'écran, `docs/HDR.md`), tramage 10→8 bits, débanding GPU ; détecte PQ/HLG/BT.2020 **et la capacité de chaque écran par EDID** (passthrough branché mais impossible : fenêtre 8 bits — `docs/HDR.md`) | `verif-hdr` 29/29 |
| **MPRIS** (s.34) | touches média et widget du bureau : `org.mpris.MediaPlayer2.rmplayer`, état publié, Volume/Shuffle/LoopStatus/Rate réglables, commandes exécutées par l'interface (réveil même en pause) | `verif-mpris` 27/27 (module seul) + 8 contrôles d'intégration |
| **Vignettes** (s.34) | survoler la barre de progression montre l'image de l'instant pointé (décodeur autonome, fil de travail, 320×180, 4 à 175 ms) | `verif-vignettes` 14/14 + 3 contrôles d'intégration |
| **Playlist** (s.34) | lecture **aléatoire** (chaque élément une fois, `Ctrl+A`, 🔀, mémorisé) et **glisser-déposer** avec repère, ordre enregistré ; volet **borné** (300 px, max 420), lignes à interaction unique (clic = lire, glisser = déplacer), ✕ toujours visible, texte tronqué | `verif-playlist` 18/18 |
| **Lots 1 à 6** (s.37) | fichiers récents, A-B réglable, export/import, style des sous-titres, langues, couleur, rogner/glisser, signets, souris, décodeur par codec, icône de notification, démarrage automatique, priorité, cadence, thèmes, encodage | un banc par fonction (`README.md`, § Outils) |
| **Saut en pause, pistes audio** (s.37) | l'image suit un saut même en pause ; piste audio choisie par priorités de langues, commentaires écartés, `Ctrl+J` | `verif-saut-pause` 5/5, `verif-audio-pistes` 11/11 |
| **Sortie audio** (s.37) | les vraies sorties PipeWire par leur nom, changement en cours de lecture (menu, préférences, `Ctrl+Maj+J`) | `verif-peripheriques` 17/17 |
| **Fenêtres détachables** (s.37) | Préférences, Statistiques, Aide, À propos en vraies fenêtres système, mémorisées | `verif-fenetres-detachables` 24/24 |
| **Décodage hors du fil UI** (2026-12-12, branche `decodage-hors-ui`) | le fil `rmplayer-decodage` décode un paquet à la fois et entretient l'audio ; l'interface ne fait que prendre une image prête (file de 3 images / ~100 Mo, images d'une génération périmée jetées) ; flux cpal dans le fil `rmplayer-audio`. **Le verrou du lecteur est tenu pendant tout un tour d'`update()`** (piège 141). Tour d'interface max pendant des sauts : **2 572 → 25 ms en 4K**, 1 107 → 11 ms en 1080p. Limite : une lecture réseau bloquée tient encore le verrou | 223 tests unitaires, bancs saut/audio/boucle/modes/réseau/périphériques ; §3 de `docs/AVANCEMENT.md` |
| **Affichage sans conversion CPU** (2026-12-13, branche `affichage/sans-copie`) | seuils glibc au démarrage (défauts de page 4K ÷20) ; `SWS_ACCURATE_RND` seulement s'il sert (4K natif 47 → 23 ms/image) ; **rendu YUV** : sans filtre ni réduction CPU, les plans NV12/YUV420P partent au GPU et un shader glow les convertit (décodage 1080p VA-API −71 % de CPU, 2,7× moins d'octets) ; réglage `video.rendu_yuv` ; **10 bits** (P010/YUV420P10, SDR) en textures R16 avec le tramage du réglage fait par le shader au lieu de libplacebo (décodage 1080p VA-API −75 %, 4K −48 %), repli RGBA si R16 absent | `verif-rendu-yuv` 14/14, `verif-hdr` 36/36, `docs/ETUDE-RENDU-YUV.md` |
| **Renommage RMPlayer** (s.37) | binaire `rmplayer`, MPRIS, dossiers `~/.config/rmplayer` ; l'ancien dossier `kplayer` est copié au premier lancement ; dépôt GitHub | `verif-migration` 7/7 |

Réglages : `interface.window_pos/size/maximized`, `playback.shuffle`. Outils :
`installer-association.sh`, `regle-fenetre-kwin.sh`. Détail et mesures : §6.38 à §6.40 de
`docs/AVANCEMENT.md`.

## Ce qu'il reste à faire, dans l'ordre


**Tout le plan est fait** : les cinq chantiers (fenêtre, association, playlist, vignettes,
MPRIS), la finition des réglages (⑥→⑨) **et le HDR** (⑩, session 35 : conversion tonale,
tramage 10→8, débanding GPU). L'**affichage sans rapatriement** (dmabuf → EGLImage) est fait
et **actif par défaut** depuis le 2026-12-13 (`video.affichage_dmabuf`, repli automatique sur le
rendu YUV avec copie hors Wayland/EGL) — voir `docs/ETUDE-RENDU-YUV.md` §3. La fenêtre reste en
RGBA 8 bits SDR, et c'est dit dans `src/hdr.rs`. Voir `docs/HDR.md`.

**Pour de nouvelles fonctions** : le reste à faire réel (vérifié dans le code) est dans
**`docs/PROCHAINES-FONCTIONS.md`**, et la façon de les ajouter sans produire un faux « fait »
dans **`docs/AJOUTER-UNE-FONCTION.md`**. Les **lots 1 à 6** y sont faits (s.37) ; il y reste, avec la raison de chacun : C4 (autres
moniteurs), F2 (passthrough HDR), F3 (langue d'interface), F6, le reste de F5, la piste audio
externe.

## Les sept pièges qui coûtent une session si on les oublie

1. **Un réglage enregistré n'est pas un réglage appliqué** : vérifier qu'un pixel change.
2. **`ctx.*` pendant `ctx.input(...)` fige la fenêtre** et KWin la tue.
3. **`egui::Context::set_fonts` remplace TOUTES les polices** (réinstaller la police de secours).
4. **Ne jamais sauter un filtre parce qu'une copie a eu lieu** : `transferred != null` est vrai
   toujours → tous les filtres CPU sont perdus en décodage matériel (régression de la s.31).
5. **Wayland** : pas de position de fenêtre pour le client (règle KWin), et une **sonde de
   protocole doit partager le tampon** de la connexion — sinon elle avale la première donnée.
6. **Un chemin d'interface qui appelle le moteur en direct saute tout le reste** (règles de
   profil, sous-titres, OSD) : « suivant » le faisait, et `let _ =` cachait l'échec.
7. **Deux suites de vérification en parallèle rendent des résultats faux sans le dire** : un
   banc qui capture l'écran mesure la fenêtre de l'autre. `tout-verifier.sh` prend un verrou.

Depuis le fil de décodage, un huitième : **ne jamais reprendre le verrou du lecteur dans
l'interface** — il est pris une fois par tour d'`update()`, tout passe par `self.player` (piège 141).

Trois de plus, rencontrés en session 38 :
- **Deux rmplayer ouverts se partagent les commandes MPRIS** (touches média, widget) : en essai,
  n'en garder qu'un.
- **`run.sh` lance le binaire de `main`**, pas celui d'une branche de test ou d'un worktree
  `.wt-*` : lancer le binaire du worktree directement.
- **Écran 21:9 en mode « Rogner »** : l'image est plus grande que la fenêtre (2560×1440 dans
  2560×1080) ; tout ce qui se cale sur le rectangle de l'image sort de l'écran.

Les **141 pièges**, avec le détail de chacun, sont en **§4 de `docs/AVANCEMENT.md`** — c'est la
seule section longue qu'il vaut la peine de parcourir avant d'écrire du code.

## Où lire quoi (uniquement sur question précise)

| Question | Fichier |
|---|---|
| Ce qui marche / ce qui reste, par domaine | `docs/ETAT-DU-PROJET.md` |
| **Quelle fonction ajouter ensuite** (ce qui manque vraiment) | `docs/PROCHAINES-FONCTIONS.md` |
| **Comment ajouter une fonction** (recette, pièges, bancs) | `docs/AJOUTER-UNE-FONCTION.md` |
| Chiffres et plan d'optimisation | `docs/OPTIMISATION.md` |
| API, structures, modules | `docs/ETAT-TECHNIQUE.md` |
| Fonctionnalités et limites assumées | `docs/INVENTAIRE-FONCTIONNALITES.md` |
| Sessions 2 à 31 (détail historique) | `docs/AVANCEMENT-ARCHIVE.md` |
| **Faire relire le projet par un tiers** (Claude, un collègue) | `docs/BRIEF-REVUE-EXTERNE.md` — budget de lecture, six vérifications qui valent mieux que la lecture, deux pièges à faux positifs |

## Vérifier avant de conclure

```bash
export LD_LIBRARY_PATH=/opt/ffmpeg-7.1/lib
cargo test --release                    # 210 tests
tools/verif-rapide.sh <sujet>           # module touché : hdr, playlist, vignettes, mpris, ui…
tools/sante-hdr.sh                      # ≈ 10 s, après une mise à jour Mesa/pilote/noyau : Vulkan, libplacebo, VA-API
tools/verif-hdr.sh                      # HDR seul (36 contrôles, mires en nits)
tools/verif-mpris.sh                    # le module seul (27 contrôles, --mpris-test)
tools/verif-vignettes.sh                # le module seul (14 contrôles, ~20 s)
tools/tout-verifier.sh                  # tous les bancs, 0 échec attendu (~50 min) ; seulement si le changement est transversal
tools/etat-court.sh                     # remet cette fiche à jour (après la suite)
tools/bench-optimisation.sh             # re-mesure les gains GPU et l'AV1
```

Puis **committer** (`git add -A && git commit`, et `git tag session<N>` en fin de session), et
éventuellement **archiver** : `tar czf sauvegardes/rmplayer-<date>-session<N>.tar.gz src docs tools
assets icon.png Cargo.toml Cargo.lock .cargo run.sh README.md .gitignore`
(`assets/` et `icon.png` servent à `installer-association.sh` : les oublier donne une archive qui ne reconstruit pas l'association de fichiers — omission constatée à la session 36), et **vérifier** par extraction
comparée (`diff -r`), pas seulement `gzip -t`.
