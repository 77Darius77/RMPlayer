//! Image vidéo en attente d'affichage.
//!
//! **Zéro recopie entre le décodeur et la texture** : `scale_frame_to_rgba` écrit directement
//! dans un `Vec<Color32>` (le format de pixels d'egui), qui est déplacé ici dans une
//! `Arc<ColorImage>`. L'interface passe ensuite cette `Arc` à `TextureHandle::set` : seul le
//! pointeur est copié. Avant, chaque rafraîchissement de la fenêtre clonait le tampon (~33 Mo en
//! 4K), le reconvertissait pixel par pixel (`from_rgba_unmultiplied`) et le renvoyait au GPU,
//! même quand aucune nouvelle image n'était arrivée.
//!
//! **`generation`** compte les images reçues : l'interface ne téléverse la texture que si ce
//! compteur a changé depuis le dernier envoi (une image vidéo à 24 i/s n'est envoyée qu'une fois,
//! même si la fenêtre se redessine à 60 Hz ou plus).
//!
//! **Image YUV** (`ContenuImage::Yuv`) : les plans sont gardés tels quels ; l'interface les fait
//! convertir par le GPU (`rendu_yuv.rs`) dans une texture native qu'egui affiche comme l'autre.

use std::sync::Arc;

use egui::ColorImage;

use crate::player::{ContenuImage, ImageDmabuf, ImageYuv};

/// État du rendu vidéo
pub struct VideoRenderer {
    /// Dernière image reçue (alpha opaque, donc prémultipliée = non prémultipliée).
    image: Option<Arc<ColorImage>>,
    /// Ou dernière image YUV reçue (exclusif avec `image`).
    yuv: Option<Arc<ImageYuv>>,
    /// Ou surface VA-API importée sans copie (étape 3, `rendu_dmabuf.rs`). La garder ici réserve
    /// la surface : le décodeur ne la réutilise qu'une fois l'image remplacée (et lue par le GPU).
    dmabuf: Option<Arc<ImageDmabuf>>,
    /// Nombre d'images reçues depuis le lancement (y compris les effacements).
    generation: u64,
}

impl VideoRenderer {
    /// Créer un nouveau renderer
    pub fn new() -> Self {
        tracing::info!("Rendu vidéo initialisé (mode egui, sans recopie)");
        Self { image: None, yuv: None, dmabuf: None, generation: 0 }
    }

    /// Remplace l'image courante. Un tampon vide, ou dont la taille ne correspond pas aux
    /// dimensions, efface l'image (rien n'est affiché).
    pub fn update_frame(&mut self, contenu: ContenuImage, width: u32, height: u32) {
        let attendu = (width as usize) * (height as usize);
        self.image = None;
        self.yuv = None;
        self.dmabuf = None;
        match contenu {
            ContenuImage::Rgba(pixels) => {
                if attendu > 0 && pixels.len() == attendu {
                    self.image = Some(Arc::new(ColorImage::new([width as usize, height as usize], pixels)));
                }
            }
            ContenuImage::Yuv(y) => {
                if attendu > 0
                    && y.largeur == width
                    && y.hauteur == height
                    && y.plans.len() == ImageYuv::octets_attendus(y.format, width, height)
                {
                    self.yuv = Some(Arc::new(y));
                }
            }
            ContenuImage::Dmabuf(d) => {
                if attendu > 0 && d.largeur == width && d.hauteur == height {
                    self.dmabuf = Some(Arc::new(d));
                }
            }
        }
        self.generation = self.generation.wrapping_add(1);
    }

    /// Efface l'image (rien n'est affiché).
    pub fn effacer(&mut self) {
        self.update_frame(ContenuImage::Rgba(Vec::new()), 0, 0);
    }

    /// L'image courante si elle est en RGBA (copie du pointeur seulement).
    pub fn image(&self) -> Option<Arc<ColorImage>> {
        self.image.clone()
    }

    /// L'image courante si elle est en YUV (copie du pointeur seulement).
    pub fn yuv(&self) -> Option<Arc<ImageYuv>> {
        self.yuv.clone()
    }

    /// L'image courante si elle est restée dans le GPU (dmabuf).
    pub fn dmabuf(&self) -> Option<Arc<ImageDmabuf>> {
        self.dmabuf.clone()
    }

    /// Une image (RGBA, YUV ou dmabuf) est-elle à afficher ?
    #[cfg(test)]
    pub fn a_une_image(&self) -> bool {
        self.image.is_some() || self.yuv.is_some() || self.dmabuf.is_some()
    }

    /// Change à chaque `update_frame` : sert à ne téléverser la texture que si l'image a changé.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Obtenir les dimensions de la frame (0,0 sans image)
    pub fn get_dimensions(&self) -> (u32, u32) {
        match (&self.image, &self.yuv, &self.dmabuf) {
            (Some(i), _, _) => (i.size[0] as u32, i.size[1] as u32),
            (None, Some(y), _) => (y.largeur, y.hauteur),
            (None, None, Some(d)) => (d.largeur, d.hauteur),
            (None, None, None) => (0, 0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Color32;

    #[test]
    fn la_generation_change_a_chaque_image_et_pas_a_la_lecture() {
        let mut r = VideoRenderer::new();
        let g0 = r.generation();
        r.update_frame(ContenuImage::Rgba(vec![Color32::BLACK; 4]), 2, 2);
        let g1 = r.generation();
        assert_ne!(g0, g1);
        let _ = r.image();
        let _ = r.image();
        assert_eq!(r.generation(), g1, "lire l'image ne doit pas la marquer comme nouvelle");
        r.update_frame(ContenuImage::Rgba(vec![Color32::WHITE; 4]), 2, 2);
        assert_ne!(r.generation(), g1);
    }

    #[test]
    fn l_image_est_partagee_sans_recopie() {
        let mut r = VideoRenderer::new();
        r.update_frame(ContenuImage::Rgba(vec![Color32::RED; 6]), 3, 2);
        let a = r.image().unwrap();
        let b = r.image().unwrap();
        assert!(Arc::ptr_eq(&a, &b));
        assert_eq!(a.size, [3, 2]);
        assert_eq!(r.get_dimensions(), (3, 2));
    }

    #[test]
    fn un_tampon_vide_ou_incoherent_efface_l_image() {
        let mut r = VideoRenderer::new();
        r.update_frame(ContenuImage::Rgba(vec![Color32::RED; 4]), 2, 2);
        r.effacer();
        assert!(r.image().is_none());
        assert_eq!(r.get_dimensions(), (0, 0));
        r.update_frame(ContenuImage::Rgba(vec![Color32::RED; 3]), 2, 2);
        assert!(r.image().is_none());
    }

    fn yuv(l: u32, h: u32) -> ImageYuv {
        let format = crate::player::FormatYuv::Nv12;
        ImageYuv { format, largeur: l, hauteur: h, coef: 1, plage_complete: false,
                   tramage: crate::config::Dither::Aucun,
                   plans: vec![128; ImageYuv::octets_attendus(format, l, h)] }
    }

    #[test]
    fn une_image_yuv_est_gardee_et_remplace_le_rgba() {
        let mut r = VideoRenderer::new();
        r.update_frame(ContenuImage::Rgba(vec![Color32::RED; 4]), 2, 2);
        r.update_frame(ContenuImage::Yuv(yuv(5, 3)), 5, 3);
        assert!(r.image().is_none());
        assert!(r.a_une_image());
        assert_eq!(r.get_dimensions(), (5, 3));
        assert_eq!(r.yuv().unwrap().taille_chroma(), (3, 2));
        r.update_frame(ContenuImage::Rgba(vec![Color32::RED; 4]), 2, 2);
        assert!(r.yuv().is_none() && r.image().is_some());
    }

    #[test]
    fn une_image_yuv_incoherente_efface() {
        let mut r = VideoRenderer::new();
        let mut y = yuv(4, 4);
        y.plans.pop();
        r.update_frame(ContenuImage::Yuv(y), 4, 4);
        assert!(!r.a_une_image());
        r.update_frame(ContenuImage::Yuv(yuv(4, 4)), 4, 2);
        assert!(!r.a_une_image());
    }
}
