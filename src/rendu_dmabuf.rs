//! Import d'une surface VA-API exportée en dmabuf dans des textures OpenGL (EGLImage), sans
//! aucune copie par le processeur. Étape 3 de `docs/ETUDE-RENDU-YUV.md`.
//!
//! **Chaîne** : le fil de décodage exporte la surface (`av_hwframe_map` → `AV_PIX_FMT_DRM_PRIME`,
//! `player::exporter_dmabuf`) ; ici, chaque plan (Y en `R8`/`R16`, UV en `GR88`/`GR1616`) devient
//! une `EGLImage` (`EGL_EXT_image_dma_buf_import`, modificateur de disposition mémoire transmis par
//! `EGL_EXT_image_dma_buf_import_modifiers`), attachée à une texture par
//! `glEGLImageTargetTexture2DOES` (`GL_OES_EGL_image`). Le shader YUV existant
//! (`rendu_yuv.rs`) convertit ensuite comme pour des plans téléversés : mêmes matrice, plage et
//! tramage, d'où une image identique.
//!
//! **Contexte** : eframe crée son contexte par glutin avec `ApiPreference::FallbackEgl`, soit EGL
//! sous Wayland et **GLX d'abord** sous X11 (Xvfb des bancs compris). egui_glow n'expose pas
//! l'`EGLDisplay` ; on le lit par `eglGetCurrentDisplay` dans `update()`, où le contexte est
//! courant. Sous GLX, il vaut `EGL_NO_DISPLAY` : l'import est déclaré indisponible et le lecteur
//! garde le rapatriement.
//!
//! **Durée de vie et synchronisation** : la surface reste réservée tant que l'`ImageDmabuf` vit
//! (`player::CadreDrm`). Après le dessin, une barrière (`glFenceSync`) est posée ; l'image et ses
//! `EGLImage` ne sont libérées qu'à l'import suivant, barrière franchie : le décodeur ne réécrit
//! jamais une surface que le GPU lit encore.

use std::ffi::{c_char, c_void, CStr};
use std::sync::Arc;

use eframe::glow::{self, HasContext};

use crate::player::{FormatYuv, ImageDmabuf};

type EglDisplay = *mut c_void;
type EglImage = *mut c_void;

const EGL_EXTENSIONS: i32 = 0x3055;
const EGL_VENDOR: i32 = 0x3053;
const EGL_VERSION: i32 = 0x3054;
const EGL_NONE: i32 = 0x3038;
const EGL_WIDTH: i32 = 0x3057;
const EGL_HEIGHT: i32 = 0x3056;
const EGL_LINUX_DMA_BUF_EXT: u32 = 0x3270;
const EGL_LINUX_DRM_FOURCC_EXT: i32 = 0x3271;
const EGL_DMA_BUF_PLANE0_FD_EXT: i32 = 0x3272;
const EGL_DMA_BUF_PLANE0_OFFSET_EXT: i32 = 0x3273;
const EGL_DMA_BUF_PLANE0_PITCH_EXT: i32 = 0x3274;
const EGL_DMA_BUF_PLANE0_MODIFIER_LO_EXT: i32 = 0x3443;
const EGL_DMA_BUF_PLANE0_MODIFIER_HI_EXT: i32 = 0x3444;

/// `DRM_FORMAT_MOD_INVALID` : disposition implicite (le pilote la connaît), aucun modificateur à
/// transmettre. `DRM_FORMAT_MOD_LINEAR` : 0.
const MOD_INVALIDE: u64 = 0x00ff_ffff_ffff_ffff;
const MOD_LINEAIRE: u64 = 0;

/// Code fourcc DRM (`drm_fourcc.h`).
pub const fn fourcc(c: &[u8; 4]) -> u32 {
    c[0] as u32 | (c[1] as u32) << 8 | (c[2] as u32) << 16 | (c[3] as u32) << 24
}
pub const DRM_R8: u32 = fourcc(b"R8  ");
pub const DRM_GR88: u32 = fourcc(b"GR88");
pub const DRM_R16: u32 = fourcc(b"R16 ");
pub const DRM_GR1616: u32 = fourcc(b"GR32");
pub const DRM_NV12: u32 = fourcc(b"NV12");
pub const DRM_P010: u32 = fourcc(b"P010");

/// Un plan à importer : une `EGLImage` d'un seul plan, au format DRM « une couleur » qui convient
/// au shader (`R8`/`R16` pour Y, `GR88`/`GR1616` pour UV : R = U, G = V).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlanDmabuf {
    pub fourcc: u32,
    pub fd: i32,
    pub offset: i64,
    pub pitch: i64,
    pub modifier: u64,
    pub largeur: u32,
    pub hauteur: u32,
}

/// Couche telle que la décrit `AVDRMLayerDescriptor`, réduite à ce dont on a besoin (testable sans
/// FFmpeg).
#[derive(Debug, Clone)]
pub struct CoucheDrm {
    pub format: u32,
    /// (index de l'objet, décalage, pas) de chaque plan.
    pub plans: Vec<(usize, i64, i64)>,
}

/// Les deux plans (Y puis UV) à importer, à partir des objets (fd, modificateur) et des couches du
/// descripteur. Deux dispositions sont acceptées : couches séparées (`VA_EXPORT_SURFACE_SEPARATE_LAYERS`,
/// ce que demande FFmpeg : `R8` + `GR88`, ou `R16` + `GR1616`), ou une couche composite à deux plans
/// (`NV12`, `P010`), découpée ici en deux images d'un plan.
pub fn plans_dmabuf(
    format: FormatYuv,
    largeur: u32,
    hauteur: u32,
    objets: &[(i32, u64)],
    couches: &[CoucheDrm],
) -> Result<[PlanDmabuf; 2], String> {
    let (fy, fuv, composite) = match format {
        FormatYuv::Nv12 => (DRM_R8, DRM_GR88, DRM_NV12),
        FormatYuv::P010 => (DRM_R16, DRM_GR1616, DRM_P010),
        f => return Err(format!("format {f:?} non exportable")),
    };
    let (cl, ch) = (largeur.div_ceil(2), hauteur.div_ceil(2));
    let plan = |fourcc: u32, (objet, offset, pitch): (usize, i64, i64), l: u32, h: u32| -> Result<PlanDmabuf, String> {
        let &(fd, modifier) = objets.get(objet).ok_or("objet dmabuf absent")?;
        if fd < 0 || pitch <= 0 || offset < 0 {
            return Err("plan dmabuf invalide".into());
        }
        Ok(PlanDmabuf { fourcc, fd, offset, pitch, modifier, largeur: l, hauteur: h })
    };
    match couches {
        [y, uv] if y.format == fy && uv.format == fuv && !y.plans.is_empty() && !uv.plans.is_empty() => {
            Ok([plan(fy, y.plans[0], largeur, hauteur)?, plan(fuv, uv.plans[0], cl, ch)?])
        }
        [c] if c.format == composite && c.plans.len() == 2 => {
            Ok([plan(fy, c.plans[0], largeur, hauteur)?, plan(fuv, c.plans[1], cl, ch)?])
        }
        _ => Err(format!(
            "disposition dmabuf inattendue ({} couches : {:?})",
            couches.len(),
            couches.iter().map(|c| nom_fourcc(c.format)).collect::<Vec<_>>()
        )),
    }
}

/// Le code fourcc en texte (journal).
pub fn nom_fourcc(f: u32) -> String {
    f.to_le_bytes().iter().map(|&b| if b.is_ascii_graphic() { b as char } else { ' ' }).collect::<String>().trim_end().to_string()
}

/// Attributs `eglCreateImageKHR` d'un plan. Le modificateur n'est transmis que s'il est explicite ;
/// sans l'extension `_modifiers`, seul un modificateur implicite ou linéaire est importable.
pub fn attributs(p: &PlanDmabuf, modifiers: bool) -> Result<Vec<i32>, String> {
    let mut a = vec![
        EGL_WIDTH, p.largeur as i32,
        EGL_HEIGHT, p.hauteur as i32,
        EGL_LINUX_DRM_FOURCC_EXT, p.fourcc as i32,
        EGL_DMA_BUF_PLANE0_FD_EXT, p.fd,
        EGL_DMA_BUF_PLANE0_OFFSET_EXT, p.offset as i32,
        EGL_DMA_BUF_PLANE0_PITCH_EXT, p.pitch as i32,
    ];
    if p.modifier != MOD_INVALIDE {
        if modifiers {
            a.extend([
                EGL_DMA_BUF_PLANE0_MODIFIER_LO_EXT, (p.modifier & 0xffff_ffff) as u32 as i32,
                EGL_DMA_BUF_PLANE0_MODIFIER_HI_EXT, (p.modifier >> 32) as u32 as i32,
            ]);
        } else if p.modifier != MOD_LINEAIRE {
            return Err(format!("modificateur 0x{:x} sans EGL_EXT_image_dma_buf_import_modifiers", p.modifier));
        }
    }
    a.push(EGL_NONE);
    Ok(a)
}

/// Fonctions EGL/GL chargées dynamiquement (`libEGL.so.1`, la même bibliothèque que glutin : le
/// contexte courant y est visible).
struct Egl {
    _bib: libloading::Library,
    get_error: unsafe extern "C" fn() -> i32,
    create_image: unsafe extern "C" fn(EglDisplay, *mut c_void, u32, *mut c_void, *const i32) -> EglImage,
    destroy_image: unsafe extern "C" fn(EglDisplay, EglImage) -> u32,
    target_texture: unsafe extern "C" fn(u32, EglImage),
}

/// Une image importée et dessinée, gardée jusqu'à ce que le GPU ait fini de la lire.
struct EnVol {
    images: Vec<EglImage>,
    _image: Arc<ImageDmabuf>,
    barriere: Option<glow::Fence>,
}

/// Résultat de la sonde, gardé pour le journal et la documentation.
#[derive(Debug, Clone)]
pub struct Sonde {
    pub egl: bool,
    pub version: String,
    pub import: bool,
    pub modifiers: bool,
    pub oes_egl_image: bool,
}

impl Sonde {
    pub fn resume(&self) -> String {
        if !self.egl {
            return "contexte non EGL (GLX : session X11 ou Xvfb)".into();
        }
        format!(
            "EGL {}, EGL_EXT_image_dma_buf_import {}, _modifiers {}, GL_OES_EGL_image {}",
            self.version,
            oui(self.import),
            oui(self.modifiers),
            oui(self.oes_egl_image)
        )
    }
}

fn oui(b: bool) -> &'static str {
    if b { "oui" } else { "non" }
}

pub struct ImporteurDmabuf {
    gl: Arc<glow::Context>,
    egl: Egl,
    display: EglDisplay,
    modifiers: bool,
    /// Textures attachées aux `EGLImage` (Y, UV) ; distinctes de celles du téléversement.
    pub tex_y: glow::Texture,
    pub tex_uv: glow::Texture,
    en_vol: Vec<EnVol>,
    /// Images importées (diagnostic, journal à la fermeture).
    pub importees: u64,
    /// Panne simulée par un banc (`RMPLAYER_BANC_DMABUF`) : `refus-import` (eglCreateImage refusé
    /// à la 10e image) ou `image-fausse` (image importée noire à la vérification). Vide en usage
    /// normal.
    pub simulation: String,
}

unsafe fn charger<T: Copy>(bib: &libloading::Library, get_proc: unsafe extern "C" fn(*const c_char) -> *mut c_void, nom: &CStr) -> Option<T> {
    // `eglGetProcAddress` d'abord (extensions), puis le symbole exporté.
    let p = get_proc(nom.as_ptr());
    let p = if p.is_null() {
        bib.get::<*mut c_void>(nom.to_bytes_with_nul()).ok().map(|s| *s).unwrap_or(std::ptr::null_mut())
    } else {
        p
    };
    if p.is_null() {
        None
    } else {
        Some(std::mem::transmute_copy::<*mut c_void, T>(&p))
    }
}

impl ImporteurDmabuf {
    /// Sonde le contexte courant et prépare l'import. `Err` (avec la sonde) si le contexte n'est
    /// pas EGL ou s'il manque une extension : le lecteur garde alors le rapatriement.
    pub fn nouveau(gl: Arc<glow::Context>) -> Result<(Self, Sonde), (String, Sonde)> {
        let mut sonde = Sonde { egl: false, version: String::new(), import: false, modifiers: false, oes_egl_image: false };
        let refus = |m: &str, s: &Sonde| Err((m.to_string(), s.clone()));
        unsafe {
            let Ok(bib) = libloading::Library::new("libEGL.so.1") else {
                return refus("libEGL.so.1 introuvable", &sonde);
            };
            let Ok(get_proc) = bib.get::<unsafe extern "C" fn(*const c_char) -> *mut c_void>(b"eglGetProcAddress\0").map(|s| *s) else {
                return refus("eglGetProcAddress absent", &sonde);
            };
            let Ok(courant) = bib.get::<unsafe extern "C" fn() -> EglDisplay>(b"eglGetCurrentDisplay\0").map(|s| *s) else {
                return refus("eglGetCurrentDisplay absent", &sonde);
            };
            let Ok(query) = bib.get::<unsafe extern "C" fn(EglDisplay, i32) -> *const c_char>(b"eglQueryString\0").map(|s| *s) else {
                return refus("eglQueryString absent", &sonde);
            };
            let display = courant();
            if display.is_null() {
                return refus("contexte non EGL", &sonde);
            }
            sonde.egl = true;
            let texte = |nom: i32| -> String {
                let p = query(display, nom);
                if p.is_null() { String::new() } else { CStr::from_ptr(p).to_string_lossy().into_owned() }
            };
            sonde.version = format!("{} {}", texte(EGL_VERSION), texte(EGL_VENDOR)).trim().to_string();
            let ext = texte(EGL_EXTENSIONS);
            let a = |n: &str| ext.split_ascii_whitespace().any(|e| e == n);
            sonde.import = a("EGL_EXT_image_dma_buf_import") && (a("EGL_KHR_image_base") || a("EGL_KHR_image"));
            sonde.modifiers = a("EGL_EXT_image_dma_buf_import_modifiers");
            sonde.oes_egl_image = gl.supported_extensions().contains("GL_OES_EGL_image");
            if !sonde.import {
                return refus("EGL_EXT_image_dma_buf_import absente", &sonde);
            }
            if !sonde.oes_egl_image {
                return refus("GL_OES_EGL_image absente", &sonde);
            }
            let get_error = charger(&bib, get_proc, c"eglGetError");
            let create_image = charger(&bib, get_proc, c"eglCreateImageKHR");
            let destroy_image = charger(&bib, get_proc, c"eglDestroyImageKHR");
            let target_texture = charger(&bib, get_proc, c"glEGLImageTargetTexture2DOES");
            let (Some(get_error), Some(create_image), Some(destroy_image), Some(target_texture)) =
                (get_error, create_image, destroy_image, target_texture)
            else {
                return refus("fonctions EGLImage introuvables", &sonde);
            };
            let texture = |gl: &glow::Context| -> Result<glow::Texture, String> {
                let t = gl.create_texture()?;
                gl.bind_texture(glow::TEXTURE_2D, Some(t));
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);
                gl.bind_texture(glow::TEXTURE_2D, None);
                Ok(t)
            };
            let (Ok(tex_y), Ok(tex_uv)) = (texture(&gl), texture(&gl)) else {
                return refus("textures OpenGL refusées", &sonde);
            };
            let modifiers = sonde.modifiers;
            Ok((
                Self {
                    gl,
                    egl: Egl { _bib: bib, get_error, create_image, destroy_image, target_texture },
                    display,
                    modifiers,
                    tex_y,
                    tex_uv,
                    en_vol: Vec::new(),
                    importees: 0,
                    simulation: std::env::var("RMPLAYER_BANC_DMABUF").unwrap_or_default(),
                },
                sonde,
            ))
        }
    }

    /// Libère les images dont le GPU a fini la lecture. `attendre` : attend leur barrière (au plus
    /// 100 ms) au lieu de seulement la consulter.
    fn liberer(&mut self, attendre: bool) {
        let gl = &self.gl;
        let egl = &self.egl;
        let display = self.display;
        self.en_vol.retain_mut(|v| {
            if let Some(f) = v.barriere {
                let delai = if attendre { 100_000_000 } else { 0 };
                let r = unsafe { gl.client_wait_sync(f, glow::SYNC_FLUSH_COMMANDS_BIT, delai) };
                if r == glow::TIMEOUT_EXPIRED {
                    if !attendre {
                        return true;
                    }
                    tracing::warn!("Affichage dmabuf : barrière GPU non franchie après 100 ms — surface libérée quand même");
                }
                unsafe { gl.delete_sync(f) };
            }
            for &i in &v.images {
                unsafe { (egl.destroy_image)(display, i) };
            }
            false
        });
    }

    /// Importe les deux plans de `img` dans `tex_y` et `tex_uv`. L'image est gardée (« en vol »)
    /// jusqu'à ce que `apres_dessin` ait posé sa barrière et qu'un import suivant l'ait vue franchie.
    pub fn importer(&mut self, img: &Arc<ImageDmabuf>) -> Result<(), String> {
        // Les images précédentes : leur dessin date d'au moins une image vidéo, la barrière est
        // franchie depuis longtemps en pratique ; on attend quand même, par sûreté.
        self.liberer(true);
        if self.simulation == "refus-import" && self.importees >= 10 {
            return Err("refus simulé par le banc (RMPLAYER_BANC_DMABUF)".into());
        }
        let desc = img.cadre.descripteur().ok_or("descripteur dmabuf absent")?;
        let nb_obj = desc.nb_objects.clamp(0, 4) as usize;
        let objets: Vec<(i32, u64)> = desc.objects[..nb_obj].iter().map(|o| (o.fd, o.format_modifier)).collect();
        let couches: Vec<CoucheDrm> = desc.layers[..desc.nb_layers.clamp(0, 4) as usize]
            .iter()
            .map(|c| CoucheDrm {
                format: c.format,
                plans: c.planes[..c.nb_planes.clamp(0, 4) as usize]
                    .iter()
                    .map(|p| (p.object_index.max(0) as usize, p.offset as i64, p.pitch as i64))
                    .collect(),
            })
            .collect();
        let plans = plans_dmabuf(img.format, img.largeur, img.hauteur, &objets, &couches)?;
        let mut images = Vec::with_capacity(2);
        let mut resultat = Ok(());
        for (plan, tex) in plans.iter().zip([self.tex_y, self.tex_uv]) {
            let attrs = match attributs(plan, self.modifiers) {
                Ok(a) => a,
                Err(e) => {
                    resultat = Err(e);
                    break;
                }
            };
            let image = unsafe {
                (self.egl.create_image)(self.display, std::ptr::null_mut(), EGL_LINUX_DMA_BUF_EXT, std::ptr::null_mut(), attrs.as_ptr())
            };
            if image.is_null() {
                let e = unsafe { (self.egl.get_error)() };
                resultat = Err(format!(
                    "eglCreateImageKHR refusé (0x{e:x}) pour le plan {} {}×{}, modificateur 0x{:x}",
                    nom_fourcc(plan.fourcc), plan.largeur, plan.hauteur, plan.modifier
                ));
                break;
            }
            images.push(image);
            unsafe {
                let gl = &self.gl;
                while gl.get_error() != glow::NO_ERROR {}
                gl.bind_texture(glow::TEXTURE_2D, Some(tex));
                (self.egl.target_texture)(glow::TEXTURE_2D, image);
                let e = gl.get_error();
                gl.bind_texture(glow::TEXTURE_2D, None);
                if e != glow::NO_ERROR {
                    resultat = Err(format!("glEGLImageTargetTexture2DOES refusé (0x{e:x}) pour le plan {}", nom_fourcc(plan.fourcc)));
                    break;
                }
            }
        }
        if resultat.is_err() {
            for i in images {
                unsafe { (self.egl.destroy_image)(self.display, i) };
            }
            return resultat;
        }
        self.importees += 1;
        self.en_vol.push(EnVol { images, _image: img.clone(), barriere: None });
        Ok(())
    }

    /// Pose la barrière de la dernière image importée, juste après son dessin.
    pub fn apres_dessin(&mut self) {
        if let Some(v) = self.en_vol.last_mut() {
            if v.barriere.is_none() {
                v.barriere = unsafe { self.gl.fence_sync(glow::SYNC_GPU_COMMANDS_COMPLETE, 0).ok() };
            }
        }
    }
}

impl Drop for ImporteurDmabuf {
    fn drop(&mut self) {
        self.liberer(true);
        unsafe {
            self.gl.delete_texture(self.tex_y);
            self.gl.delete_texture(self.tex_uv);
        }
        tracing::info!("Affichage dmabuf : {} images importées sans copie", self.importees);
    }
}

/// Écart moyen (par canal, en niveaux sur 255) entre deux images RGBA de même taille, et part des
/// pixels dont un canal diffère de plus de 8 niveaux. `None` si les tailles diffèrent.
pub fn ecart_rgba(a: &[u8], b: &[u8]) -> Option<(f64, f64)> {
    if a.len() != b.len() || a.is_empty() || a.len() % 4 != 0 {
        return None;
    }
    let mut somme = 0u64;
    let mut forts = 0usize;
    for (pa, pb) in a.chunks_exact(4).zip(b.chunks_exact(4)) {
        let mut fort = false;
        for i in 0..3 {
            let d = (pa[i] as i32 - pb[i] as i32).unsigned_abs();
            somme += d as u64;
            fort |= d > 8;
        }
        forts += fort as usize;
    }
    let n = a.len() / 4;
    Some((somme as f64 / (n * 3) as f64, forts as f64 / n as f64))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn les_fourcc_sont_ceux_de_drm() {
        // Valeurs de drm_fourcc.h.
        assert_eq!(DRM_R8, 0x2020_3852);
        assert_eq!(DRM_GR88, 0x3838_5247);
        assert_eq!(DRM_NV12, 0x3231_564e);
        assert_eq!(DRM_P010, 0x3031_3050);
        assert_eq!(nom_fourcc(DRM_GR1616), "GR32");
        assert_eq!(nom_fourcc(DRM_R16), "R16");
    }

    #[test]
    fn couches_separees_et_composite() {
        let objets = [(7, MOD_INVALIDE)];
        let separees = [
            CoucheDrm { format: DRM_R8, plans: vec![(0, 0, 1920)] },
            CoucheDrm { format: DRM_GR88, plans: vec![(0, 1920 * 1088, 1920)] },
        ];
        let p = plans_dmabuf(FormatYuv::Nv12, 1920, 1080, &objets, &separees).unwrap();
        assert_eq!((p[0].fourcc, p[0].largeur, p[0].hauteur, p[0].offset), (DRM_R8, 1920, 1080, 0));
        assert_eq!((p[1].fourcc, p[1].largeur, p[1].hauteur, p[1].offset), (DRM_GR88, 960, 540, 1920 * 1088));
        let composite = [CoucheDrm { format: DRM_P010, plans: vec![(0, 0, 3840 * 2), (0, 3840 * 2 * 2160, 3840 * 2)] }];
        let p = plans_dmabuf(FormatYuv::P010, 3840, 2160, &objets, &composite).unwrap();
        assert_eq!((p[0].fourcc, p[1].fourcc, p[1].largeur), (DRM_R16, DRM_GR1616, 1920));
        // Largeur impaire : chroma arrondie au-dessus.
        let p = plans_dmabuf(FormatYuv::Nv12, 641, 361, &objets, &separees).unwrap();
        assert_eq!((p[1].largeur, p[1].hauteur), (321, 181));
    }

    #[test]
    fn dispositions_refusees() {
        let objets = [(7, MOD_INVALIDE)];
        // Format de couche inattendu (NV12 annoncé pour une source P010).
        let c = [CoucheDrm { format: DRM_NV12, plans: vec![(0, 0, 64), (0, 4096, 64)] }];
        assert!(plans_dmabuf(FormatYuv::P010, 64, 64, &objets, &c).is_err());
        // Objet inexistant, fd invalide.
        let c = [CoucheDrm { format: DRM_R8, plans: vec![(1, 0, 64)] }, CoucheDrm { format: DRM_GR88, plans: vec![(0, 0, 64)] }];
        assert!(plans_dmabuf(FormatYuv::Nv12, 64, 64, &objets, &c).is_err());
        let c = [CoucheDrm { format: DRM_R8, plans: vec![(0, 0, 64)] }, CoucheDrm { format: DRM_GR88, plans: vec![(0, 0, 64)] }];
        assert!(plans_dmabuf(FormatYuv::Nv12, 64, 64, &[(-1, 0)], &c).is_err());
        // Formats non exportables.
        assert!(plans_dmabuf(FormatYuv::Yuv420p, 64, 64, &objets, &c).is_err());
    }

    #[test]
    fn modificateurs() {
        let p = PlanDmabuf { fourcc: DRM_R8, fd: 3, offset: 0, pitch: 256, modifier: MOD_INVALIDE, largeur: 64, hauteur: 64 };
        let a = attributs(&p, true).unwrap();
        assert!(!a.contains(&EGL_DMA_BUF_PLANE0_MODIFIER_LO_EXT), "implicite : rien à transmettre");
        assert_eq!(*a.last().unwrap(), EGL_NONE);
        let tuile = PlanDmabuf { modifier: 0x0200_0000_1234_5678, ..p };
        let a = attributs(&tuile, true).unwrap();
        let i = a.iter().position(|&x| x == EGL_DMA_BUF_PLANE0_MODIFIER_LO_EXT).unwrap();
        assert_eq!(a[i + 1] as u32, 0x1234_5678);
        assert_eq!(a[i + 3] as u32, 0x0200_0000);
        assert!(attributs(&tuile, false).is_err(), "disposition tuilée sans l'extension : refus");
        assert!(attributs(&PlanDmabuf { modifier: MOD_LINEAIRE, ..p }, false).is_ok());
    }

    #[test]
    fn ecart_entre_images() {
        let a = vec![10u8, 20, 30, 255, 100, 100, 100, 255];
        assert_eq!(ecart_rgba(&a, &a), Some((0.0, 0.0)));
        let b = vec![13u8, 20, 30, 255, 100, 100, 112, 255];
        let (m, f) = ecart_rgba(&a, &b).unwrap();
        assert!((m - 15.0 / 6.0).abs() < 1e-9 && (f - 0.5).abs() < 1e-9);
        assert_eq!(ecart_rgba(&a, &a[..4]), None);
    }
}
