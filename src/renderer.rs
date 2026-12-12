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

use std::sync::Arc;

use egui::{Color32, ColorImage};

/// État du rendu vidéo
pub struct VideoRenderer {
    /// Dernière image reçue (alpha opaque, donc prémultipliée = non prémultipliée).
    image: Option<Arc<ColorImage>>,
    /// Nombre d'images reçues depuis le lancement (y compris les effacements).
    generation: u64,
}

impl VideoRenderer {
    /// Créer un nouveau renderer
    pub fn new() -> Self {
        tracing::info!("Rendu vidéo initialisé (mode egui, sans recopie)");
        Self { image: None, generation: 0 }
    }

    /// Remplace l'image courante. Un tampon vide, ou dont la taille ne correspond pas aux
    /// dimensions, efface l'image (rien n'est affiché).
    pub fn update_frame(&mut self, pixels: Vec<Color32>, width: u32, height: u32) {
        let attendu = (width as usize) * (height as usize);
        self.image = if attendu > 0 && pixels.len() == attendu {
            Some(Arc::new(ColorImage::new([width as usize, height as usize], pixels)))
        } else {
            None
        };
        self.generation = self.generation.wrapping_add(1);
    }

    /// L'image courante (copie du pointeur seulement).
    pub fn image(&self) -> Option<Arc<ColorImage>> {
        self.image.clone()
    }

    /// Change à chaque `update_frame` : sert à ne téléverser la texture que si l'image a changé.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Obtenir les dimensions de la frame (0,0 sans image)
    pub fn get_dimensions(&self) -> (u32, u32) {
        match &self.image {
            Some(i) => (i.size[0] as u32, i.size[1] as u32),
            None => (0, 0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn la_generation_change_a_chaque_image_et_pas_a_la_lecture() {
        let mut r = VideoRenderer::new();
        let g0 = r.generation();
        r.update_frame(vec![Color32::BLACK; 4], 2, 2);
        let g1 = r.generation();
        assert_ne!(g0, g1);
        let _ = r.image();
        let _ = r.image();
        assert_eq!(r.generation(), g1, "lire l'image ne doit pas la marquer comme nouvelle");
        r.update_frame(vec![Color32::WHITE; 4], 2, 2);
        assert_ne!(r.generation(), g1);
    }

    #[test]
    fn l_image_est_partagee_sans_recopie() {
        let mut r = VideoRenderer::new();
        r.update_frame(vec![Color32::RED; 6], 3, 2);
        let a = r.image().unwrap();
        let b = r.image().unwrap();
        assert!(Arc::ptr_eq(&a, &b));
        assert_eq!(a.size, [3, 2]);
        assert_eq!(r.get_dimensions(), (3, 2));
    }

    #[test]
    fn un_tampon_vide_ou_incoherent_efface_l_image() {
        let mut r = VideoRenderer::new();
        r.update_frame(vec![Color32::RED; 4], 2, 2);
        r.update_frame(vec![], 0, 0);
        assert!(r.image().is_none());
        assert_eq!(r.get_dimensions(), (0, 0));
        r.update_frame(vec![Color32::RED; 3], 2, 2);
        assert!(r.image().is_none());
    }
}
