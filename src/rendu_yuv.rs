//! Conversion YUV → RVB par le GPU (OpenGL, via `glow` d'eframe).
//!
//! **Pourquoi** (`docs/ETUDE-RENDU-YUV.md`) : convertir chaque image en RGBA par swscale prenait
//! l'essentiel du temps CPU du décodage, et l'image RGBA pèse 4 octets par pixel contre 1,5 en
//! YUV 4:2:0. Ici, les plans 8 bits (NV12 ou YUV420P) sont téléversés tels quels dans des
//! textures `R8`/`RG8`, les plans 10 bits (P010 ou YUV420P10, étape 2) dans des textures
//! `R16`/`RG16`, puis un shader les convertit dans une texture RGBA du GPU (FBO). Cette
//! texture est enregistrée **une fois** auprès d'egui (`register_native_glow_texture`) : l'interface
//! l'affiche exactement comme la texture RGBA d'avant (sous-titres, OSD, menus par-dessus).
//!
//! **Couleurs** : matrice (`SWS_CS_*`) et plage source sont celles que le lecteur aurait données à
//! `sws_setColorspaceDetails` ; la sortie est en plage complète, en espace gamma, comme les
//! textures egui (`egui_glow` téléverse des textures « sRGB-unaware »).
//!
//! **10 bits** : la réduction à 8 bits a lieu à l'écriture dans le FBO (RGBA8). Le shader y ajoute
//! le tramage choisi dans les préférences (« Tramage 10 → 8 bits » : bruit bleu, ordonné, blanc ou
//! aucun), qu'appliquait jusque-là l'étage `libplacebo` (`hdr.rs`) : un seuil lu dans un motif
//! (`motif_tramage`) décale chaque pixel de moins d'un niveau avant l'arrondi. Les textures `R16`
//! normalisées sont au cœur d'OpenGL 3.0 mais pas d'OpenGL ES 3.0 (extension
//! `GL_EXT_texture_norm16`) : `r16_permis` le vérifie, puis une conversion d'essai contrôle le
//! résultat ; sans eux, les sources 10 bits gardent la conversion par le CPU.
//!
//! **État OpenGL** : la conversion a lieu pendant `update()`, contexte courant, avant qu'egui ne
//! peigne. Tout ce qui est modifié ici est remis à l'état qu'egui suppose (tampon d'image par
//! défaut lié, aucun programme ni VAO, `UNPACK_ALIGNMENT` à 4) ; le reste (découpe, mélange,
//! fenêtre d'affichage) est reposé par egui à chaque peinture (`prepare_painting`).

use std::sync::Arc;

use eframe::egui_glow::ShaderVersion;
use eframe::glow::{self, HasContext};

use crate::config::Dither;
use crate::player::{FormatYuv, ImageDmabuf, ImageYuv};
use crate::rendu_dmabuf::ImporteurDmabuf;

/// Coefficients (Kr, Kb) de la matrice `SWS_CS_*` (valeurs de `libswscale/yuv2rgb.c`).
fn kr_kb(coef: i32) -> (f32, f32) {
    match coef {
        1 => (0.2126, 0.0722),  // SWS_CS_ITU709
        4 => (0.30, 0.11),      // SWS_CS_FCC
        7 => (0.212, 0.087),    // SWS_CS_SMPTE240M
        9 => (0.2627, 0.0593),  // SWS_CS_BT2020
        _ => (0.299, 0.114),    // SWS_CS_ITU601 / SMPTE170M / défaut
    }
}

/// Matrice 3×3 (lignes R, G, B) et décalage tels que `rvb = M · (y, u, v) + d`, pour des
/// échantillons de `bits` bits normalisés par `255 · 2^(bits-8)` (en 8 bits : `octet / 255` ; en
/// 10 bits : `valeur / 1020`, si bien que les bornes de la plage limitée — 64–940, chroma centrée sur
/// 512 — tombent exactement sur celles du 8 bits, comme dans swscale). Plage limitée : Y 16–235,
/// chroma 16–240 centrée sur 128 (× 2^(bits-8)) ; plage complète : Y de 0 à `2^bits - 1`. Sortie en
/// plage complète.
pub fn matrice(coef: i32, plage_complete: bool, bits: u32) -> ([[f32; 3]; 3], [f32; 3]) {
    let (kr, kb) = kr_kb(coef);
    let kg = 1.0 - kr - kb;
    let k = (1u32 << bits.saturating_sub(8)) as f32;
    let (sy, sc, oy) = if plage_complete {
        // Le blanc vaut 2^bits - 1, pas 255 · 2^(bits-8) : 1023 en 10 bits.
        let s = 255.0 * k / ((1u32 << bits) - 1) as f32;
        (s, s, 0.0)
    } else {
        (255.0 / 219.0, 255.0 / 224.0, 16.0 / 255.0)
    };
    let oc = 128.0 / 255.0;
    // R = Y' + 2(1-Kr)·Pr ; B = Y' + 2(1-Kb)·Pb ; G = Y' - (2Kb(1-Kb)/Kg)·Pb - (2Kr(1-Kr)/Kg)·Pr
    let a = [
        [1.0, 0.0, 2.0 * (1.0 - kr)],
        [1.0, -2.0 * kb * (1.0 - kb) / kg, -2.0 * kr * (1.0 - kr) / kg],
        [1.0, 2.0 * (1.0 - kb), 0.0],
    ];
    let mut m = [[0.0f32; 3]; 3];
    let mut d = [0.0f32; 3];
    for i in 0..3 {
        m[i] = [a[i][0] * sy, a[i][1] * sc, a[i][2] * sc];
        // En plage complète, la chroma reste centrée sur 2^(bits-1) = 128/255 après normalisation.
        d[i] = -(m[i][0] * oy + m[i][1] * oc + m[i][2] * oc);
    }
    (m, d)
}

/// Facteur qui ramène l'échantillon lu dans la texture (normalisé par le format de texture :
/// `/255` en `R8`, `/65535` en `R16`) à l'échelle de `matrice` (`valeur / (255 · 2^(bits-8))`).
pub fn echelle(format: FormatYuv) -> f32 {
    match format {
        FormatYuv::Nv12 | FormatYuv::Yuv420p => 1.0,
        // 10 bits de poids faible : valeur = échantillon · 65535.
        FormatYuv::Yuv420p10 => 65535.0 / 1020.0,
        // 10 bits de poids fort : valeur = échantillon · 65535 / 64.
        FormatYuv::P010 => 65535.0 / (64.0 * 1020.0),
    }
}

/// Applique `matrice` à un pixel 8 bits (référence des tests ; le shader fait le même calcul).
#[cfg(test)]
pub fn convertir_pixel(coef: i32, plage_complete: bool, y: u8, u: u8, v: u8) -> [u8; 3] {
    let r = convertir_pixel_reel(coef, plage_complete, 8, [y as u16, u as u16, v as u16]);
    r.map(|x| (x.clamp(0.0, 1.0) * 255.0).round() as u8)
}

/// `matrice` appliquée à des valeurs de `bits` bits, sans arrondi (référence des tests et de la
/// conversion d'essai du 10 bits).
pub fn convertir_pixel_reel(coef: i32, plage_complete: bool, bits: u32, yuv: [u16; 3]) -> [f32; 3] {
    let (m, d) = matrice(coef, plage_complete, bits);
    let n = 255.0 * (1u32 << (bits - 8)) as f32;
    let e = yuv.map(|x| x as f32 / n);
    let mut out = [0f32; 3];
    for i in 0..3 {
        out[i] = m[i][0] * e[0] + m[i][1] * e[1] + m[i][2] * e[2] + d[i];
    }
    out
}

/// Vrai si le contexte offre les textures `R16`/`RG16` normalisées, filtrables : cœur d'OpenGL
/// 3.0 (bureau), extension `GL_EXT_texture_norm16` en OpenGL ES 3.x.
pub fn r16_permis(major: u32, minor: u32, embarque: bool, ext_norm16: bool) -> bool {
    if embarque {
        ext_norm16
    } else {
        (major, minor) >= (3, 0)
    }
}

/// Côté du motif de tramage (carré, répété sur l'image).
pub fn cote_motif(methode: Dither) -> usize {
    match methode {
        Dither::Aucun => 0,
        Dither::Ordonne => 16,
        Dither::BruitBleu | Dither::Blanc => 64,
    }
}

/// Seuils du motif de tramage, un octet par case : le seuil vaut `(octet + 0,5) / 256`. Ordonné :
/// matrice de Bayer 16×16 ; bruit bleu : 64×64 par « void-and-cluster » (Ulichney 1993), le motif
/// classique de libplacebo et de mpv ; blanc : 64×64 pseudo-aléatoire (graine fixe). Vide pour
/// `Aucun`.
pub fn motif_tramage(methode: Dither) -> Vec<u8> {
    let n = cote_motif(methode);
    match methode {
        Dither::Aucun => Vec::new(),
        Dither::Ordonne => {
            // Bayer : entrelacement inversé des bits de (x ^ y) et de y.
            let mut v = vec![0u8; n * n];
            for y in 0..n {
                for x in 0..n {
                    let (mut r, mut a, mut b) = (0usize, x ^ y, y);
                    for _ in 0..4 {
                        r = (r << 2) | ((a & 1) << 1) | (b & 1);
                        a >>= 1;
                        b >>= 1;
                    }
                    v[y * n + x] = r as u8;
                }
            }
            v
        }
        Dither::BruitBleu => {
            let rangs = bruit_bleu(n);
            let total = (n * n) as u32;
            rangs.iter().map(|&r| (r * 256 / total) as u8).collect()
        }
        Dither::Blanc => {
            let mut x: u32 = 0x9E37_79B9;
            (0..n * n)
                .map(|_| {
                    x ^= x << 13;
                    x ^= x >> 17;
                    x ^= x << 5;
                    (x >> 24) as u8
                })
                .collect()
        }
    }
}

/// Rangs (0 à n²-1) d'un motif de bruit bleu n×n, torique, par « void-and-cluster » : on part d'un
/// motif binaire épars équilibré (amas les plus serrés déplacés vers les plus grands vides), puis
/// on numérote les points en retirant les amas les plus serrés, et enfin on remplit les vides les
/// plus grands. Énergie : gaussienne d'écart-type 1,5 (valeur d'Ulichney). Déterministe.
pub fn bruit_bleu(n: usize) -> Vec<u32> {
    let total = n * n;
    let sigma2 = 2.0 * 1.5f32 * 1.5f32;
    // Noyau torique, indexé par le décalage (dx, dy) ramené dans [0, n).
    let mut noyau = vec![0f32; total];
    for dy in 0..n {
        for dx in 0..n {
            let ex = dx.min(n - dx) as f32;
            let ey = dy.min(n - dy) as f32;
            noyau[dy * n + dx] = (-(ex * ex + ey * ey) / sigma2).exp();
        }
    }
    let ajuster = |energie: &mut [f32], p: usize, signe: f32| {
        let (px, py) = (p % n, p / n);
        for y in 0..n {
            let dy = (y + n - py) % n;
            for x in 0..n {
                let dx = (x + n - px) % n;
                energie[y * n + x] += signe * noyau[dy * n + dx];
            }
        }
    };
    // Amas le plus serré (parmi `valeur == true`) ou plus grand vide (parmi `false`).
    let extreme = |motif: &[bool], energie: &[f32], cherche_amas: bool| -> usize {
        let mut meilleur = usize::MAX;
        for p in 0..total {
            if motif[p] != cherche_amas {
                continue;
            }
            let mieux = meilleur == usize::MAX
                || if cherche_amas { energie[p] > energie[meilleur] } else { energie[p] < energie[meilleur] };
            if mieux {
                meilleur = p;
            }
        }
        meilleur
    };

    // 1. Motif initial : ~10 % de points pseudo-aléatoires, puis équilibrage.
    let mut motif = vec![false; total];
    let mut energie = vec![0f32; total];
    let mut x: u32 = 0x1234_5678;
    let uns = (total / 10).max(1);
    let mut places = 0;
    while places < uns {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        let p = x as usize % total;
        if !motif[p] {
            motif[p] = true;
            ajuster(&mut energie, p, 1.0);
            places += 1;
        }
    }
    for _ in 0..total {
        let amas = extreme(&motif, &energie, true);
        motif[amas] = false;
        ajuster(&mut energie, amas, -1.0);
        let vide = extreme(&motif, &energie, false);
        motif[vide] = true;
        ajuster(&mut energie, vide, 1.0);
        if vide == amas {
            break;
        }
    }
    let prototype = motif.clone();
    let energie_proto = energie.clone();
    let mut rangs = vec![0u32; total];

    // 2. Rangs des points du prototype : on retire l'amas le plus serré, rang décroissant.
    let mut rang = uns;
    while rang > 0 {
        let amas = extreme(&motif, &energie, true);
        motif[amas] = false;
        ajuster(&mut energie, amas, -1.0);
        rang -= 1;
        rangs[amas] = rang as u32;
    }
    // 3. Le reste : on remplit le plus grand vide, rang croissant (au-delà de la moitié, le plus
    //    grand vide des « uns » est l'amas le plus serré des « zéros » : même règle).
    let mut motif = prototype;
    let mut energie = energie_proto;
    for r in uns..total {
        let vide = extreme(&motif, &energie, false);
        motif[vide] = true;
        ajuster(&mut energie, vide, 1.0);
        rangs[vide] = r as u32;
    }
    rangs
}

const SOMMETS: &str = r#"
out vec2 v_tc;
void main() {
    // Triangle couvrant tout le tampon, sans tampon de sommets (gl_VertexID).
    vec2 p = vec2(float((gl_VertexID << 1) & 2), float(gl_VertexID & 2));
    v_tc = p;
    gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0);
}
"#;

const FRAGMENTS: &str = r#"
uniform sampler2D u_y;
uniform sampler2D u_u;
uniform sampler2D u_v;
uniform sampler2D u_motif;
uniform int u_nv12;
uniform int u_tramage;
uniform float u_echelle;
uniform mat3 u_m;
uniform vec3 u_d;
in vec2 v_tc;
out vec4 f_color;
void main() {
    float y = texture(u_y, v_tc).r;
    vec2 uv;
    if (u_nv12 == 1) {
        uv = texture(u_u, v_tc).rg;
    } else {
        uv = vec2(texture(u_u, v_tc).r, texture(u_v, v_tc).r);
    }
    vec3 rgb = u_m * (vec3(y, uv) * u_echelle) + u_d;
    if (u_tramage == 1) {
        // Seuil t dans ]0, 1[ : l'arrondi de l'écriture en RGBA8, round(x·255 + t - 0,5), devient
        // floor(x·255 + t), c'est-à-dire un tramage par seuil (ordonné ou bruit selon le motif).
        ivec2 n = textureSize(u_motif, 0);
        float t = (texelFetch(u_motif, ivec2(gl_FragCoord.xy) % n, 0).r * 255.0 + 0.5) / 256.0;
        rgb += (t - 0.5) / 255.0;
    }
    f_color = vec4(clamp(rgb, 0.0, 1.0), 1.0);
}
"#;

/// Convertisseur : programme, textures des plans, FBO et texture de sortie.
pub struct ConvertisseurYuv {
    gl: Arc<glow::Context>,
    programme: glow::Program,
    vao: glow::VertexArray,
    tex_y: glow::Texture,
    tex_u: glow::Texture,
    tex_v: glow::Texture,
    /// Motif de tramage (`R8`, `motif_tramage`) et la méthode qu'il contient.
    tex_motif: glow::Texture,
    motif_charge: Dither,
    /// Bruit bleu calculé en arrière-plan à la création (quelques dizaines de ms) : jamais dans le
    /// fil d'interface au moment d'afficher.
    bruit_bleu: Option<std::thread::JoinHandle<Vec<u8>>>,
    bruit_bleu_pret: Option<Vec<u8>>,
    fbo: glow::Framebuffer,
    sortie: glow::Texture,
    taille: (u32, u32),
    loc_m: Option<glow::UniformLocation>,
    loc_d: Option<glow::UniformLocation>,
    loc_nv12: Option<glow::UniformLocation>,
    loc_echelle: Option<glow::UniformLocation>,
    loc_tramage: Option<glow::UniformLocation>,
    /// Les sources 10 bits (textures `R16`/`RG16`) sont acceptées : `r16_permis` et conversion
    /// d'essai réussie. Sinon le lecteur les garde en RGBA.
    pub dix_bits: bool,
    /// Identifiant egui de `sortie` (enregistré une seule fois ; la texture GL garde son nom quand
    /// sa taille change).
    pub texture_id: Option<egui::TextureId>,
    /// `VideoRenderer::generation` de l'image déjà convertie dans `sortie`.
    pub generation: u64,
    /// Import des surfaces VA-API sans copie (étape 3, `rendu_dmabuf.rs`) ; `None` si le contexte
    /// ne le permet pas (GLX, extension absente) ou après un refus.
    pub dmabuf: Option<ImporteurDmabuf>,
    /// La sonde a déjà eu lieu : jamais refaite, ni après un refus (`dmabuf` remis à `None`).
    dmabuf_sonde: bool,
}

unsafe fn compiler(gl: &glow::Context, genre: u32, entete: &str, source: &str) -> Result<glow::Shader, String> {
    let s = gl.create_shader(genre)?;
    gl.shader_source(s, &format!("{entete}{source}"));
    gl.compile_shader(s);
    if !gl.get_shader_compile_status(s) {
        let journal = gl.get_shader_info_log(s);
        gl.delete_shader(s);
        return Err(format!("shader refusé : {journal}"));
    }
    Ok(s)
}

unsafe fn texture_plan(gl: &glow::Context) -> Result<glow::Texture, String> {
    let t = gl.create_texture()?;
    gl.bind_texture(glow::TEXTURE_2D, Some(t));
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);
    Ok(t)
}

impl ConvertisseurYuv {
    /// Prépare le convertisseur. Échoue (et le lecteur garde le RGBA) si le contexte n'offre pas
    /// GLSL 1.40 / ES 3.00 (textures `R8`/`RG8`, `gl_VertexID`) ou si le shader ne compile pas.
    /// Le 10 bits (`dix_bits`) est vérifié à part : son absence ne fait pas échouer le 8 bits.
    pub fn nouveau(gl: Arc<glow::Context>) -> Result<Self, String> {
        let version = ShaderVersion::get(&gl);
        if !version.is_new_shader_interface() {
            return Err(format!("OpenGL trop ancien pour le rendu YUV ({version:?})"));
        }
        let mut entete = version.version_declaration().to_string();
        if version.is_embedded() {
            entete.push_str("precision highp float;\nprecision highp int;\n");
        }
        unsafe {
            let vs = compiler(&gl, glow::VERTEX_SHADER, &entete, SOMMETS)?;
            let fs = compiler(&gl, glow::FRAGMENT_SHADER, &entete, FRAGMENTS)?;
            let programme = gl.create_program()?;
            gl.attach_shader(programme, vs);
            gl.attach_shader(programme, fs);
            gl.link_program(programme);
            gl.detach_shader(programme, vs);
            gl.detach_shader(programme, fs);
            gl.delete_shader(vs);
            gl.delete_shader(fs);
            if !gl.get_program_link_status(programme) {
                let journal = gl.get_program_info_log(programme);
                gl.delete_program(programme);
                return Err(format!("programme refusé : {journal}"));
            }
            let vao = gl.create_vertex_array()?;
            let tex_y = texture_plan(&gl)?;
            let tex_u = texture_plan(&gl)?;
            let tex_v = texture_plan(&gl)?;
            let tex_motif = texture_plan(&gl)?;
            gl.bind_texture(glow::TEXTURE_2D, Some(tex_motif));
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::NEAREST as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::NEAREST as i32);
            let sortie = texture_plan(&gl)?;
            let fbo = gl.create_framebuffer()?;
            gl.bind_texture(glow::TEXTURE_2D, None);

            gl.use_program(Some(programme));
            for (nom, unite) in [("u_y", 0), ("u_u", 1), ("u_v", 2), ("u_motif", 3)] {
                gl.uniform_1_i32(gl.get_uniform_location(programme, nom).as_ref(), unite);
            }
            let loc_m = gl.get_uniform_location(programme, "u_m");
            let loc_d = gl.get_uniform_location(programme, "u_d");
            let loc_nv12 = gl.get_uniform_location(programme, "u_nv12");
            let loc_echelle = gl.get_uniform_location(programme, "u_echelle");
            let loc_tramage = gl.get_uniform_location(programme, "u_tramage");
            gl.use_program(None);
            let v = gl.version();
            let r16 = r16_permis(v.major, v.minor, v.is_embedded, gl.supported_extensions().contains("GL_EXT_texture_norm16"));
            let gl_version = format!("{}.{}{}", v.major, v.minor, if v.is_embedded { " ES" } else { "" });
            let mut conv = Self {
                gl,
                programme,
                vao,
                tex_y,
                tex_u,
                tex_v,
                tex_motif,
                motif_charge: Dither::Aucun,
                bruit_bleu: std::thread::Builder::new()
                    .name("rmplayer-bruit-bleu".into())
                    .spawn(|| motif_tramage(Dither::BruitBleu))
                    .ok(),
                bruit_bleu_pret: None,
                fbo,
                sortie,
                taille: (0, 0),
                loc_m,
                loc_d,
                loc_nv12,
                loc_echelle,
                loc_tramage,
                dix_bits: false,
                texture_id: None,
                generation: u64::MAX,
                dmabuf: None,
                dmabuf_sonde: false,
            };
            conv.dix_bits = if !r16 {
                tracing::info!("Rendu YUV : textures R16 absentes (OpenGL {gl_version}) — sources 10 bits converties par le CPU");
                false
            } else {
                match conv.essai_10_bits() {
                    Ok(()) => true,
                    Err(e) => {
                        tracing::warn!("Rendu YUV : essai 10 bits refusé ({e}) — sources 10 bits converties par le CPU");
                        false
                    }
                }
            };
            tracing::info!(
                "Rendu YUV : convertisseur OpenGL prêt ({version:?}, OpenGL {gl_version}, {})",
                if conv.dix_bits { "8 et 10 bits" } else { "8 bits" }
            );
            Ok(conv)
        }
    }

    /// Conversion d'essai d'une petite image 10 bits (YUV420P10 puis P010) dont le résultat est
    /// connu : un pilote qui accepterait `R16` sans le lire correctement est écarté ici, au lieu
    /// d'afficher une image fausse.
    fn essai_10_bits(&mut self) -> Result<(), String> {
        // Gris moyen et rouge (BT.709, plage limitée) : Y, U, V en 10 bits.
        let cas: [[u16; 3]; 2] = [[502, 512, 512], [250, 409, 960]];
        for format in [FormatYuv::Yuv420p10, FormatYuv::P010] {
            for yuv in cas {
                let decale = if format == FormatYuv::P010 { 6 } else { 0 };
                // 2×2 : quatre Y, puis une seule case de chroma (U puis V, entrelacés ou non : même
                // ordre).
                let mut plans: Vec<u16> = vec![yuv[0] << decale; 4];
                plans.extend([yuv[1] << decale, yuv[2] << decale]);
                let img = ImageYuv {
                    format,
                    largeur: 2,
                    hauteur: 2,
                    coef: 1,
                    plage_complete: false,
                    tramage: Dither::Aucun,
                    plans: plans.iter().flat_map(|v| v.to_ne_bytes()).collect(),
                };
                unsafe { while self.gl.get_error() != glow::NO_ERROR {} }
                self.convertir(&img)?;
                let erreur = unsafe { self.gl.get_error() };
                if erreur != glow::NO_ERROR {
                    return Err(format!("erreur OpenGL 0x{erreur:x} ({format:?})"));
                }
                let (_, _, rgba) = self.lire_rgba().ok_or("relecture impossible")?;
                let attendu = convertir_pixel_reel(1, false, 10, yuv).map(|x| (x.clamp(0.0, 1.0) * 255.0).round() as i32);
                for i in 0..3 {
                    if (rgba[i] as i32 - attendu[i]).abs() > 2 {
                        return Err(format!("{format:?} : {:?} au lieu de {attendu:?}", &rgba[..3]));
                    }
                }
            }
        }
        Ok(())
    }

    /// Charge le motif de tramage de `methode` s'il n'est pas déjà dans la texture. Le bruit bleu
    /// vient du calcul lancé à la création (attendu ici s'il n'est pas fini, une seule fois).
    unsafe fn charger_motif(&mut self, methode: Dither) {
        if methode == Dither::Aucun || methode == self.motif_charge {
            return;
        }
        let motif = if methode == Dither::BruitBleu {
            if self.bruit_bleu_pret.is_none() {
                self.bruit_bleu_pret = Some(match self.bruit_bleu.take().map(|f| f.join()) {
                    Some(Ok(m)) => m,
                    _ => motif_tramage(Dither::BruitBleu),
                });
            }
            self.bruit_bleu_pret.clone().unwrap_or_default()
        } else {
            motif_tramage(methode)
        };
        let n = cote_motif(methode) as i32;
        let gl = &self.gl;
        gl.bind_texture(glow::TEXTURE_2D, Some(self.tex_motif));
        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
        gl.tex_image_2d(
            glow::TEXTURE_2D, 0, glow::R8 as i32, n, n, 0, glow::RED, glow::UNSIGNED_BYTE,
            glow::PixelUnpackData::Slice(Some(&motif)),
        );
        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
        gl.bind_texture(glow::TEXTURE_2D, None);
        self.motif_charge = methode;
        tracing::info!("Rendu YUV : motif de tramage « {} » chargé ({n}×{n})", methode.libelle());
    }

    /// Taille de la dernière image convertie ((0, 0) avant la première).
    pub fn taille_sortie(&self) -> (u32, u32) {
        self.taille
    }

    /// La texture de sortie (RGBA, première ligne de l'image en `t = 0`, comme une texture egui).
    pub fn texture_sortie(&self) -> glow::Texture {
        self.sortie
    }

    /// Convertit `img` dans la texture de sortie.
    pub fn convertir(&mut self, img: &ImageYuv) -> Result<(), String> {
        let (l, h) = (img.largeur as i32, img.hauteur as i32);
        let (cl, ch) = img.taille_chroma();
        let (cl, ch) = (cl as i32, ch as i32);
        if img.plans.len() != ImageYuv::octets_attendus(img.format, img.largeur, img.hauteur) || l <= 0 || h <= 0 {
            return Err("plans incohérents".into());
        }
        let tramer = img.format.dix_bits() && img.tramage != Dither::Aucun;
        if tramer {
            unsafe { self.charger_motif(img.tramage) };
        }
        let gl = &self.gl;
        let o = img.format.octets_echantillon();
        let taille_y = (l * h) as usize * o;
        let taille_c = (cl * ch) as usize * o;
        // 8 bits : R8/RG8 en octets ; 10 bits : R16/RG16 normalisés en mots de 16 bits.
        let (r, rg, genre) = if o == 2 {
            (glow::R16, glow::RG16, glow::UNSIGNED_SHORT)
        } else {
            (glow::R8, glow::RG8, glow::UNSIGNED_BYTE)
        };
        unsafe {
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            let envoyer = |tex: glow::Texture, interne: u32, format: u32, w: i32, hh: i32, octets: &[u8]| {
                gl.bind_texture(glow::TEXTURE_2D, Some(tex));
                gl.tex_image_2d(
                    glow::TEXTURE_2D, 0, interne as i32, w, hh, 0, format, genre,
                    glow::PixelUnpackData::Slice(Some(octets)),
                );
            };
            envoyer(self.tex_y, r, glow::RED, l, h, &img.plans[..taille_y]);
            if img.format.semi_planaire() {
                envoyer(self.tex_u, rg, glow::RG, cl, ch, &img.plans[taille_y..taille_y + 2 * taille_c]);
            } else {
                envoyer(self.tex_u, r, glow::RED, cl, ch, &img.plans[taille_y..taille_y + taille_c]);
                envoyer(self.tex_v, r, glow::RED, cl, ch, &img.plans[taille_y + taille_c..]);
            }
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
            let planaire = [self.tex_y, self.tex_u, self.tex_v];
            self.dessiner(img.format, img.largeur, img.hauteur, img.coef, img.plage_complete, tramer, planaire)
        }
    }

    /// Prépare l'import dmabuf (sonde du contexte : EGL, extensions). Journalise une fois le
    /// résultat ; sans import, `dmabuf` reste `None` et le lecteur garde le rapatriement.
    pub fn brancher_dmabuf(&mut self) {
        if self.dmabuf_sonde {
            return;
        }
        self.dmabuf_sonde = true;
        match ImporteurDmabuf::nouveau(self.gl.clone()) {
            Ok((imp, sonde)) => {
                tracing::info!("Affichage dmabuf : sonde — {} → import disponible", sonde.resume());
                self.dmabuf = Some(imp);
            }
            Err((motif, sonde)) => {
                tracing::info!("Affichage dmabuf : sonde — {} → indisponible ({motif}), rapatriement conservé", sonde.resume());
            }
        }
    }

    /// Importe la surface de `img` (sans copie) et la convertit dans la texture de sortie.
    pub fn convertir_dmabuf(&mut self, img: &Arc<ImageDmabuf>) -> Result<(), String> {
        let imp = self.dmabuf.as_mut().ok_or("import dmabuf indisponible")?;
        if !matches!(img.format, FormatYuv::Nv12 | FormatYuv::P010) || img.largeur == 0 || img.hauteur == 0 {
            return Err(format!("format dmabuf inattendu ({:?})", img.format));
        }
        imp.importer(img)?;
        let textures = [imp.tex_y, imp.tex_uv, imp.tex_uv];
        let tramer = img.format.dix_bits() && img.tramage != Dither::Aucun;
        if tramer {
            unsafe { self.charger_motif(img.tramage) };
        }
        let r = unsafe { self.dessiner(img.format, img.largeur, img.hauteur, img.coef, img.plage_complete, tramer, textures) };
        if let Some(imp) = self.dmabuf.as_mut() {
            imp.apres_dessin();
        }
        r
    }

    /// Convertit les plans liés à `textures` (Y, U ou UV, V) dans la texture de sortie.
    #[allow(clippy::too_many_arguments)]
    unsafe fn dessiner(
        &mut self,
        format: FormatYuv,
        largeur: u32,
        hauteur: u32,
        coef: i32,
        plage_complete: bool,
        tramer: bool,
        textures: [glow::Texture; 3],
    ) -> Result<(), String> {
        let gl = &self.gl;
        let (l, h) = (largeur as i32, hauteur as i32);
        {
            if self.taille != (largeur, hauteur) {
                gl.bind_texture(glow::TEXTURE_2D, Some(self.sortie));
                gl.tex_image_2d(
                    glow::TEXTURE_2D, 0, glow::RGBA8 as i32, l, h, 0, glow::RGBA, glow::UNSIGNED_BYTE,
                    glow::PixelUnpackData::Slice(None),
                );
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo));
                gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(self.sortie), 0);
                let etat = gl.check_framebuffer_status(glow::FRAMEBUFFER);
                gl.bind_framebuffer(glow::FRAMEBUFFER, None);
                if etat != glow::FRAMEBUFFER_COMPLETE {
                    gl.bind_texture(glow::TEXTURE_2D, None);
                    return Err(format!("tampon d'image incomplet (0x{etat:x})"));
                }
                self.taille = (largeur, hauteur);
            }

            let (m, d) = matrice(coef, plage_complete, if format.dix_bits() { 10 } else { 8 });
            // GLSL attend la matrice par colonnes.
            let colonnes = [
                m[0][0], m[1][0], m[2][0],
                m[0][1], m[1][1], m[2][1],
                m[0][2], m[1][2], m[2][2],
            ];
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo));
            gl.viewport(0, 0, l, h);
            gl.disable(glow::SCISSOR_TEST);
            gl.disable(glow::BLEND);
            gl.disable(glow::CULL_FACE);
            gl.disable(glow::DEPTH_TEST);
            gl.disable(glow::FRAMEBUFFER_SRGB);
            gl.use_program(Some(self.programme));
            gl.uniform_matrix_3_f32_slice(self.loc_m.as_ref(), false, &colonnes);
            gl.uniform_3_f32(self.loc_d.as_ref(), d[0], d[1], d[2]);
            gl.uniform_1_i32(self.loc_nv12.as_ref(), format.semi_planaire() as i32);
            gl.uniform_1_f32(self.loc_echelle.as_ref(), echelle(format));
            gl.uniform_1_i32(self.loc_tramage.as_ref(), tramer as i32);
            for (unite, tex) in [(0, textures[0]), (1, textures[1]), (2, textures[2]), (3, self.tex_motif)] {
                gl.active_texture(glow::TEXTURE0 + unite);
                gl.bind_texture(glow::TEXTURE_2D, Some(tex));
            }
            gl.bind_vertex_array(Some(self.vao));
            gl.draw_arrays(glow::TRIANGLES, 0, 3);

            // Retour à l'état qu'egui suppose.
            gl.bind_vertex_array(None);
            for unite in [3, 2, 1, 0] {
                gl.active_texture(glow::TEXTURE0 + unite);
                gl.bind_texture(glow::TEXTURE_2D, None);
            }
            gl.use_program(None);
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        }
        Ok(())
    }

    /// Relit la texture de sortie en octets RGBA (capture de l'image affichée).
    pub fn lire_rgba(&self) -> Option<(u32, u32, Vec<u8>)> {
        let (l, h) = self.taille;
        if l == 0 || h == 0 {
            return None;
        }
        let mut octets = vec![0u8; l as usize * h as usize * 4];
        unsafe {
            let gl = &self.gl;
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo));
            gl.pixel_store_i32(glow::PACK_ALIGNMENT, 1);
            gl.read_pixels(
                0, 0, l as i32, h as i32, glow::RGBA, glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut octets)),
            );
            gl.pixel_store_i32(glow::PACK_ALIGNMENT, 4);
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        }
        Some((l, h, octets))
    }
}

impl Drop for ConvertisseurYuv {
    fn drop(&mut self) {
        unsafe {
            let gl = &self.gl;
            gl.delete_program(self.programme);
            gl.delete_vertex_array(self.vao);
            gl.delete_framebuffer(self.fbo);
            for t in [self.tex_y, self.tex_u, self.tex_v, self.tex_motif, self.sortie] {
                gl.delete_texture(t);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RVB → YUV de référence (formules de la norme), pour vérifier l'inverse.
    fn vers_yuv(coef: i32, complete: bool, rgb: [f32; 3]) -> [u8; 3] {
        let (kr, kb) = kr_kb(coef);
        let y = kr * rgb[0] + (1.0 - kr - kb) * rgb[1] + kb * rgb[2];
        let pb = (rgb[2] - y) / (2.0 * (1.0 - kb));
        let pr = (rgb[0] - y) / (2.0 * (1.0 - kr));
        let (yy, cb, cr) = if complete {
            (y * 255.0, pb * 255.0 + 128.0, pr * 255.0 + 128.0)
        } else {
            (16.0 + y * 219.0, 128.0 + pb * 224.0, 128.0 + pr * 224.0)
        };
        [yy.round().clamp(0.0, 255.0) as u8, cb.round().clamp(0.0, 255.0) as u8, cr.round().clamp(0.0, 255.0) as u8]
    }

    #[test]
    fn noir_et_blanc_aux_bornes_de_la_plage() {
        for coef in [1, 5, 9] {
            assert_eq!(convertir_pixel(coef, false, 16, 128, 128), [0, 0, 0]);
            assert_eq!(convertir_pixel(coef, false, 235, 128, 128), [255, 255, 255]);
            assert_eq!(convertir_pixel(coef, true, 0, 128, 128), [0, 0, 0]);
            assert_eq!(convertir_pixel(coef, true, 255, 128, 128), [255, 255, 255]);
            // Hors plage limitée : écrêté, pas replié.
            assert_eq!(convertir_pixel(coef, false, 4, 128, 128), [0, 0, 0]);
        }
    }

    #[test]
    fn les_primaires_reviennent_a_un_niveau_pres() {
        let couleurs = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [0.78, 0.2, 0.16], [0.5, 0.5, 0.5]];
        for coef in [1, 5, 9] {
            for complete in [false, true] {
                for c in couleurs {
                    let [y, u, v] = vers_yuv(coef, complete, c);
                    let rgb = convertir_pixel(coef, complete, y, u, v);
                    for i in 0..3 {
                        let attendu = (c[i] * 255.0).round() as i32;
                        assert!(
                            (rgb[i] as i32 - attendu).abs() <= 2,
                            "coef {coef} complète {complete} couleur {c:?} : {rgb:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn la_matrice_depend_du_choix() {
        // Le même rouge YUV ne donne pas le même RVB en BT.601 et en BT.709 (piège de la matrice
        // par défaut de swscale) : la matrice choisie est bien appliquée.
        let [y, u, v] = vers_yuv(1, false, [0.78, 0.2, 0.16]);
        assert_ne!(convertir_pixel(1, false, y, u, v), convertir_pixel(5, false, y, u, v));
        assert_ne!(convertir_pixel(1, false, y, u, v), convertir_pixel(1, true, y, u, v));
    }

    #[test]
    fn le_10_bits_rejoint_le_8_bits_aux_memes_niveaux() {
        // Une valeur 10 bits égale à 4× une valeur 8 bits donne la même couleur (plage limitée),
        // comme swscale : 64/940 = noir/blanc, chroma centrée sur 512.
        for coef in [1, 5, 9] {
            for (y, u, v) in [(16u16, 128u16, 128u16), (235, 128, 128), (81, 90, 240), (145, 54, 34)] {
                let r8 = convertir_pixel_reel(coef, false, 8, [y, u, v]);
                let r10 = convertir_pixel_reel(coef, false, 10, [y * 4, u * 4, v * 4]);
                for i in 0..3 {
                    assert!((r8[i] - r10[i]).abs() < 1e-5, "coef {coef} {y},{u},{v} : {r8:?} / {r10:?}");
                }
            }
        }
        // Plage complète : 0 et 1023 aux bornes, 512 sans couleur.
        let noir = convertir_pixel_reel(1, true, 10, [0, 512, 512]);
        let blanc = convertir_pixel_reel(1, true, 10, [1023, 512, 512]);
        for i in 0..3 {
            assert!(noir[i].abs() < 1e-5 && (blanc[i] - 1.0).abs() < 1e-5, "{noir:?} {blanc:?}");
        }
        // Les pas intermédiaires du 10 bits tombent entre deux niveaux 8 bits : c'est ce que le
        // tramage doit répartir.
        let a = convertir_pixel_reel(1, false, 10, [500, 512, 512])[0] * 255.0;
        let b = convertir_pixel_reel(1, false, 10, [501, 512, 512])[0] * 255.0;
        assert!((b - a - 255.0 / 876.0).abs() < 1e-3, "pas de {} niveau", b - a);
    }

    #[test]
    fn l_echelle_ramene_les_echantillons_r16_a_la_matrice() {
        // Ce que lit le shader : échantillon normalisé (/65535) × échelle = valeur / 1020.
        for v in [64u16, 512, 940, 1023] {
            let attendu = v as f32 / 1020.0;
            let p010 = ((v << 6) as f32 / 65535.0) * echelle(FormatYuv::P010);
            let planaire = (v as f32 / 65535.0) * echelle(FormatYuv::Yuv420p10);
            assert!((p010 - attendu).abs() < 1e-6 && (planaire - attendu).abs() < 1e-6, "{v}");
        }
        assert_eq!(echelle(FormatYuv::Nv12), 1.0);
        assert_eq!(echelle(FormatYuv::Yuv420p), 1.0);
    }

    #[test]
    fn r16_exige_gl3_ou_l_extension_gles() {
        assert!(r16_permis(3, 0, false, false));
        assert!(r16_permis(4, 6, false, false));
        assert!(!r16_permis(2, 1, false, false));
        // GLES 3.x : seulement avec GL_EXT_texture_norm16.
        assert!(!r16_permis(3, 2, true, false));
        assert!(r16_permis(3, 0, true, true));
    }

    /// Chaque seuil d'un motif de côté n apparaît le même nombre de fois (répartition uniforme).
    fn uniforme(motif: &[u8]) {
        let mut compte = [0usize; 256];
        for &v in motif {
            compte[v as usize] += 1;
        }
        let attendu = motif.len() / 256;
        assert!(compte.iter().all(|&c| c == attendu), "répartition {:?}", &compte[..8]);
    }

    #[test]
    fn les_motifs_de_tramage_sont_uniformes() {
        assert!(motif_tramage(Dither::Aucun).is_empty());
        let bayer = motif_tramage(Dither::Ordonne);
        assert_eq!(bayer.len(), 256);
        uniforme(&bayer);
        // Bayer : les quatre cases d'un carré 2×2 sont réparties sur les quatre quarts de la plage.
        let mut coin: Vec<u8> = [bayer[0], bayer[1], bayer[16], bayer[17]].iter().map(|v| v / 64).collect();
        coin.sort();
        assert_eq!(coin, vec![0, 1, 2, 3]);
        let bleu = motif_tramage(Dither::BruitBleu);
        assert_eq!(bleu.len(), 64 * 64);
        uniforme(&bleu);
        let blanc = motif_tramage(Dither::Blanc);
        assert_eq!(blanc.len(), 64 * 64);
    }

    #[test]
    fn le_bruit_bleu_n_a_pas_de_basses_frequences() {
        // Rangs : une permutation de 0..n².
        let n = 32;
        let rangs = bruit_bleu(n);
        let mut tri = rangs.clone();
        tri.sort();
        assert!(tri.iter().enumerate().all(|(i, &r)| r == i as u32));
        // Bruit bleu : les moyennes de blocs 4×4 varient beaucoup moins que pour un bruit blanc
        // (écart-type attendu d'un bruit blanc : σ/4 ; mesuré ici : 2,5 fois moins).
        let moyennes = |v: &[f32]| -> f32 {
            let mut m = Vec::new();
            for by in 0..n / 4 {
                for bx in 0..n / 4 {
                    let mut s = 0.0;
                    for y in 0..4 {
                        for x in 0..4 {
                            s += v[(by * 4 + y) * n + bx * 4 + x];
                        }
                    }
                    m.push(s / 16.0);
                }
            }
            let moy = m.iter().sum::<f32>() / m.len() as f32;
            (m.iter().map(|x| (x - moy).powi(2)).sum::<f32>() / m.len() as f32).sqrt()
        };
        let bleu: Vec<f32> = rangs.iter().map(|&r| r as f32 / (n * n) as f32).collect();
        let sigma_blanc = (1.0f32 / 12.0).sqrt() / 4.0;
        let s = moyennes(&bleu);
        assert!(s < sigma_blanc / 2.0, "écart-type des blocs {s} (bruit blanc ≈ {sigma_blanc})");
        // Deux voisins n'ont presque jamais des seuils proches (pas d'amas).
        let proches = (0..n * n)
            .filter(|&p| {
                let q = (p / n) * n + (p % n + 1) % n;
                (rangs[p] as i64 - rangs[q] as i64).abs() < (n * n / 32) as i64
            })
            .count();
        assert!(proches < n * n / 50, "{proches} voisins proches");
    }
}
