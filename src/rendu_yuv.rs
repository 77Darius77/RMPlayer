//! Conversion YUV → RVB par le GPU (OpenGL, via `glow` d'eframe).
//!
//! **Pourquoi** (`docs/ETUDE-RENDU-YUV.md`) : convertir chaque image en RGBA par swscale prenait
//! l'essentiel du temps CPU du décodage, et l'image RGBA pèse 4 octets par pixel contre 1,5 en
//! YUV 4:2:0. Ici, les plans 8 bits (NV12 ou YUV420P) sont téléversés tels quels dans des
//! textures `R8`/`RG8`, puis un shader les convertit dans une texture RGBA du GPU (FBO). Cette
//! texture est enregistrée **une fois** auprès d'egui (`register_native_glow_texture`) : l'interface
//! l'affiche exactement comme la texture RGBA d'avant (sous-titres, OSD, menus par-dessus).
//!
//! **Couleurs** : matrice (`SWS_CS_*`) et plage source sont celles que le lecteur aurait données à
//! `sws_setColorspaceDetails` ; la sortie est en plage complète, en espace gamma, comme les
//! textures egui (`egui_glow` téléverse des textures « sRGB-unaware »).
//!
//! **État OpenGL** : la conversion a lieu pendant `update()`, contexte courant, avant qu'egui ne
//! peigne. Tout ce qui est modifié ici est remis à l'état qu'egui suppose (tampon d'image par
//! défaut lié, aucun programme ni VAO, `UNPACK_ALIGNMENT` à 4) ; le reste (découpe, mélange,
//! fenêtre d'affichage) est reposé par egui à chaque peinture (`prepare_painting`).

use std::sync::Arc;

use eframe::egui_glow::ShaderVersion;
use eframe::glow::{self, HasContext};

use crate::player::{FormatYuv, ImageYuv};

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
/// échantillons normalisés (`octet / 255`). Plage limitée : Y 16–235, chroma 16–240 centrée sur
/// 128 ; plage complète : Y 0–255, chroma centrée sur 128. Sortie en plage complète.
pub fn matrice(coef: i32, plage_complete: bool) -> ([[f32; 3]; 3], [f32; 3]) {
    let (kr, kb) = kr_kb(coef);
    let kg = 1.0 - kr - kb;
    let (sy, sc, oy) = if plage_complete {
        (1.0, 1.0, 0.0)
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
        d[i] = -(m[i][0] * oy + m[i][1] * oc + m[i][2] * oc);
    }
    (m, d)
}

/// Applique `matrice` à un pixel (référence des tests ; le shader fait le même calcul).
#[cfg(test)]
pub fn convertir_pixel(coef: i32, plage_complete: bool, y: u8, u: u8, v: u8) -> [u8; 3] {
    let (m, d) = matrice(coef, plage_complete);
    let e = [y as f32 / 255.0, u as f32 / 255.0, v as f32 / 255.0];
    let mut out = [0u8; 3];
    for i in 0..3 {
        let x = m[i][0] * e[0] + m[i][1] * e[1] + m[i][2] * e[2] + d[i];
        out[i] = (x.clamp(0.0, 1.0) * 255.0).round() as u8;
    }
    out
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
uniform int u_nv12;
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
    vec3 rgb = u_m * vec3(y, uv) + u_d;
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
    fbo: glow::Framebuffer,
    sortie: glow::Texture,
    taille: (u32, u32),
    loc_m: Option<glow::UniformLocation>,
    loc_d: Option<glow::UniformLocation>,
    loc_nv12: Option<glow::UniformLocation>,
    /// Identifiant egui de `sortie` (enregistré une seule fois ; la texture GL garde son nom quand
    /// sa taille change).
    pub texture_id: Option<egui::TextureId>,
    /// `VideoRenderer::generation` de l'image déjà convertie dans `sortie`.
    pub generation: u64,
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
            let sortie = texture_plan(&gl)?;
            let fbo = gl.create_framebuffer()?;
            gl.bind_texture(glow::TEXTURE_2D, None);

            gl.use_program(Some(programme));
            for (nom, unite) in [("u_y", 0), ("u_u", 1), ("u_v", 2)] {
                gl.uniform_1_i32(gl.get_uniform_location(programme, nom).as_ref(), unite);
            }
            let loc_m = gl.get_uniform_location(programme, "u_m");
            let loc_d = gl.get_uniform_location(programme, "u_d");
            let loc_nv12 = gl.get_uniform_location(programme, "u_nv12");
            gl.use_program(None);
            tracing::info!("Rendu YUV : convertisseur OpenGL prêt ({version:?})");
            Ok(Self {
                gl,
                programme,
                vao,
                tex_y,
                tex_u,
                tex_v,
                fbo,
                sortie,
                taille: (0, 0),
                loc_m,
                loc_d,
                loc_nv12,
                texture_id: None,
                generation: u64::MAX,
            })
        }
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
        let gl = &self.gl;
        let taille_y = (l * h) as usize;
        let taille_c = (cl * ch) as usize;
        unsafe {
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            let envoyer = |tex: glow::Texture, interne: u32, format: u32, w: i32, hh: i32, octets: &[u8]| {
                gl.bind_texture(glow::TEXTURE_2D, Some(tex));
                gl.tex_image_2d(
                    glow::TEXTURE_2D, 0, interne as i32, w, hh, 0, format, glow::UNSIGNED_BYTE,
                    glow::PixelUnpackData::Slice(Some(octets)),
                );
            };
            envoyer(self.tex_y, glow::R8, glow::RED, l, h, &img.plans[..taille_y]);
            match img.format {
                FormatYuv::Nv12 => {
                    envoyer(self.tex_u, glow::RG8, glow::RG, cl, ch, &img.plans[taille_y..taille_y + 2 * taille_c]);
                }
                FormatYuv::Yuv420p => {
                    envoyer(self.tex_u, glow::R8, glow::RED, cl, ch, &img.plans[taille_y..taille_y + taille_c]);
                    envoyer(self.tex_v, glow::R8, glow::RED, cl, ch, &img.plans[taille_y + taille_c..]);
                }
            }
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);

            if self.taille != (img.largeur, img.hauteur) {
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
                self.taille = (img.largeur, img.hauteur);
            }

            let (m, d) = matrice(img.coef, img.plage_complete);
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
            gl.uniform_1_i32(self.loc_nv12.as_ref(), (img.format == FormatYuv::Nv12) as i32);
            for (unite, tex) in [(0, self.tex_y), (1, self.tex_u), (2, self.tex_v)] {
                gl.active_texture(glow::TEXTURE0 + unite);
                gl.bind_texture(glow::TEXTURE_2D, Some(tex));
            }
            gl.bind_vertex_array(Some(self.vao));
            gl.draw_arrays(glow::TRIANGLES, 0, 3);

            // Retour à l'état qu'egui suppose.
            gl.bind_vertex_array(None);
            for unite in [2, 1, 0] {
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
            for t in [self.tex_y, self.tex_u, self.tex_v, self.sortie] {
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
}
