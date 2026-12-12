//! Fil de décodage vidéo — le décodage sort du fil de l'interface.
//!
//! Avant ce module, `update()` appelait `tick_audio()` puis `pump_video_frame()` à chaque tour :
//! ce dernier pouvait lire et décoder jusqu'à 512 paquets d'affilée (conversion `sws_scale`
//! comprise). Un saut, surtout en 4K, figeait l'interface — mesuré : un tour de 2,6 s en 4K et de
//! 1,1 s en 1080p pendant une série de sauts.
//!
//! Désormais le lecteur vit dans un `Mutex` partagé entre deux fils :
//!
//! - le fil **`rmplayer-decodage`** boucle : il prend le verrou, entretient l'audio
//!   (`tick_audio`, en lecture), décode **un seul paquet** si la file d'images prêtes n'est pas
//!   pleine (`pump_video_step`), puis relâche le verrou. Quand il n'a rien à faire, il dort sur
//!   une variable de condition, avec un délai court pour l'audio ;
//! - l'**interface** prend le verrou pour la durée d'un tour d'`update()` (voir `Partage`) et ne
//!   fait que **dépiler** une image déjà décodée quand elle est due (`pump_video_ready`).
//!
//! **Ordre des verrous (pas d'interblocage).** Le fil de décodage n'appelle jamais egui pendant
//! qu'il tient le lecteur : il demande un redessin (`request_repaint`) seulement après l'avoir
//! relâché. L'interface, elle, peut tenir le lecteur pendant des appels `ctx.*` : aucun cycle
//! n'est possible, puisque l'autre fil n'attend jamais egui en tenant le lecteur.
//!
//! **Pourquoi un verrou tenu pendant tout le tour d'interface**, plutôt qu'un verrou pris à chaque
//! accès : `ui.rs` et `settings.rs` touchent le lecteur à près de 270 endroits, souvent dans un
//! `if let` / `match` dont la garde temporaire vit jusqu'à la fin du bloc (édition 2021). Un
//! second accès dans le bloc reprendrait le même verrou depuis le même fil : interblocage
//! silencieux, dans un menu rarement ouvert. Tenir un seul verrou par tour supprime ce risque, ne
//! change rien au code existant (`self.player.xxx()` passe par `Deref`), et le fil de décodage
//! travaille pendant tout le reste de l'intervalle entre deux images (attente de l'écran
//! comprise). L'interface n'attend au pire que la fin du paquet en cours.

use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use parking_lot::{ArcMutexGuard, Condvar, Mutex, MutexGuard, RawMutex};

use crate::player::{PlayerState, VideoPlayer, IMAGES_PRETES_MAX};

/// Sommeil du fil en lecture quand il n'a rien à décoder : assez court pour que le tampon audio
/// (120 ms par défaut) soit toujours alimenté à temps.
const SOMMEIL_LECTURE: Duration = Duration::from_millis(4);
/// Sommeil hors lecture (pause, arrêt) : l'interface réveille le fil quand elle a besoin d'une
/// image (saut en pause), le délai n'est qu'un filet de sécurité.
const SOMMEIL_REPOS: Duration = Duration::from_millis(20);

/// Le lecteur partagé tel que l'interface le voit (champ `App::player`).
pub type PlayerPartage = Partage<VideoPlayer>;

/// Signaux entre l'interface et le fil de décodage.
pub struct Signaux {
    /// Réveille le fil (image dépilée, commande, demande d'image en pause, arrêt).
    reveil: Condvar,
    /// Demande d'arrêt du fil (fermeture de l'application).
    arret: AtomicBool,
    /// En pause, l'interface attend une image (saut en pause, piège 122) : le fil décode alors
    /// jusqu'à en avoir une. Hors de ce cas, rien n'est décodé en pause.
    demande_image: AtomicBool,
}

/// Une valeur partagée entre l'interface et un fil de travail, dont l'interface **tient le
/// verrou** entre `prendre()` et `rendre()` (un tour d'`update()`).
///
/// `Deref` / `DerefMut` donnent accès à la valeur tant que le verrou est tenu ; y accéder hors du
/// verrou est une erreur de programmation, signalée par une panique explicite plutôt que par un
/// accès concurrent. À la création, le verrou est tenu (le programme principal configure le
/// lecteur avant le premier tour).
pub struct Partage<T: Send + 'static> {
    valeur: Arc<Mutex<T>>,
    garde: Option<ArcMutexGuard<RawMutex, T>>,
    signaux: Arc<Signaux>,
    fil: Option<std::thread::JoinHandle<()>>,
}

impl<T: Send + 'static> Partage<T> {
    pub fn new(valeur: T) -> Self {
        let valeur = Arc::new(Mutex::new(valeur));
        let garde = Some(valeur.lock_arc());
        Self {
            valeur,
            garde,
            signaux: Arc::new(Signaux {
                reveil: Condvar::new(),
                arret: AtomicBool::new(false),
                demande_image: AtomicBool::new(false),
            }),
            fil: None,
        }
    }

    /// Prend le verrou (début d'un tour d'interface). Sans effet s'il est déjà tenu.
    pub fn prendre(&mut self) {
        if self.garde.is_none() {
            self.garde = Some(self.valeur.lock_arc());
        }
    }

    /// Rend le verrou (fin d'un tour d'interface), en le **cédant** au fil qui l'attend : sans
    /// cette équité, l'interface pourrait le reprendre aussitôt au tour suivant.
    pub fn rendre(&mut self) {
        if let Some(garde) = self.garde.take() {
            ArcMutexGuard::unlock_fair(garde);
        }
    }

    /// Réveille le fil de travail (il dort sur la variable de condition).
    pub fn reveiller(&self) {
        self.signaux.reveil.notify_one();
    }

    /// En pause : l'interface attend (ou n'attend plus) une image.
    pub fn demander_image(&self, oui: bool) {
        let avant = self.signaux.demande_image.swap(oui, Ordering::Relaxed);
        if oui && !avant {
            self.reveiller();
        }
    }

    pub fn fil_demarre(&self) -> bool {
        self.fil.is_some()
    }

    /// Démarre le fil de travail `nom`, qui reçoit la valeur partagée et les signaux.
    fn demarrer(
        &mut self,
        nom: &str,
        corps: impl FnOnce(Arc<Mutex<T>>, Arc<Signaux>) + Send + 'static,
    ) {
        if self.fil.is_some() {
            return;
        }
        let valeur = Arc::clone(&self.valeur);
        let signaux = Arc::clone(&self.signaux);
        match std::thread::Builder::new()
            .name(nom.into())
            .spawn(move || corps(valeur, signaux))
        {
            Ok(fil) => self.fil = Some(fil),
            Err(e) => tracing::error!("Fil « {} » impossible à créer : {}", nom, e),
        }
    }
}

impl<T: Send + 'static> Deref for Partage<T> {
    type Target = T;
    fn deref(&self) -> &T {
        self.garde
            .as_deref()
            .expect("lecteur consulté hors de son verrou (prendre() manquant)")
    }
}

impl<T: Send + 'static> DerefMut for Partage<T> {
    fn deref_mut(&mut self) -> &mut T {
        self.garde
            .as_deref_mut()
            .expect("lecteur modifié hors de son verrou (prendre() manquant)")
    }
}

impl<T: Send + 'static> Drop for Partage<T> {
    /// Rend le verrou AVANT d'attendre le fil (sinon le fil, bloqué sur le verrou, ne verrait
    /// jamais la demande d'arrêt), puis l'arrête proprement.
    fn drop(&mut self) {
        self.rendre();
        self.signaux.arret.store(true, Ordering::Relaxed);
        self.signaux.reveil.notify_all();
        if let Some(fil) = self.fil.take() {
            if fil.join().is_err() {
                tracing::error!("Le fil de décodage s'est terminé par une panique");
            }
        }
    }
}

impl Partage<VideoPlayer> {
    /// Démarre le fil `rmplayer-decodage` (une fois : au premier tour d'interface, quand le
    /// contexte egui existe pour les demandes de redessin).
    pub fn demarrer_decodage(&mut self, ctx: egui::Context) {
        self.demarrer("rmplayer-decodage", move |lecteur, signaux| {
            boucle_decodage(&lecteur, &signaux, || ctx.request_repaint());
            tracing::info!("Fil de décodage arrêté");
        });
        if self.fil_demarre() {
            tracing::info!("Fil de décodage démarré (rmplayer-decodage)");
        }
    }
}

/// La boucle du fil de décodage. `repeindre` est appelé **verrou relâché** (voir l'en-tête).
fn boucle_decodage(lecteur: &Mutex<VideoPlayer>, signaux: &Signaux, repeindre: impl Fn()) {
    while !signaux.arret.load(Ordering::Relaxed) {
        let mut garde = lecteur.lock();
        if signaux.arret.load(Ordering::Relaxed) {
            break;
        }
        let etat = garde.state();
        let en_lecture = etat == PlayerState::Playing;
        if en_lecture {
            garde.tick_audio();
        }
        let decoder = match etat {
            PlayerState::Playing => true,
            PlayerState::Paused => signaux.demande_image.load(Ordering::Relaxed),
            _ => false,
        };
        let mut travail = false;
        let mut repeint = false;
        if decoder {
            let avant = garde.images_pretes();
            travail = garde.pump_video_step();
            // Une image nouvelle (utile en pause, où egui ne redessine pas seul) ou un état qui
            // change (fin de média → enchaînement de la playlist, erreur de décodage).
            repeint = garde.images_pretes() > avant || garde.state() != etat;
        }
        if travail && garde.images_pretes() < IMAGES_PRETES_MAX {
            // Encore du travail : on cède le verrou (à l'interface si elle l'attend) et on continue.
            MutexGuard::unlock_fair(garde);
        } else {
            let delai = if en_lecture { SOMMEIL_LECTURE } else { SOMMEIL_REPOS };
            signaux.reveil.wait_for(&mut garde, delai);
            drop(garde);
        }
        if repeint {
            repeindre();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn le_verrou_est_tenu_a_la_creation_et_rendu_a_la_demande() {
        let mut p = Partage::new(5u32);
        *p += 1;
        assert_eq!(*p, 6);
        let valeur = Arc::clone(&p.valeur);
        assert!(valeur.try_lock().is_none(), "tenu par l'interface");
        p.rendre();
        assert_eq!(*valeur.try_lock().expect("rendu"), 6);
        p.prendre();
        assert!(valeur.try_lock().is_none(), "repris");
    }

    #[test]
    #[should_panic(expected = "hors de son verrou")]
    fn acceder_hors_du_verrou_est_signale() {
        let mut p = Partage::new(1u8);
        p.rendre();
        let _ = *p;
    }

    #[test]
    fn le_fil_travaille_entre_deux_tours_et_s_arrete_a_la_destruction() {
        let mut p = Partage::new(0u64);
        p.demarrer("test-partage", |valeur, signaux| {
            while !signaux.arret.load(Ordering::Relaxed) {
                let mut g = valeur.lock();
                *g += 1;
                signaux.reveil.wait_for(&mut g, Duration::from_millis(1));
            }
        });
        // Verrou tenu : le fil ne peut pas avancer.
        let fige = *p;
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(*p, fige);
        // Rendu : le fil avance.
        p.rendre();
        std::thread::sleep(Duration::from_millis(30));
        p.prendre();
        assert!(*p > fige, "le fil a travaillé pendant que le verrou était rendu");
        // Destruction avec le verrou tenu : pas d'interblocage (rendu avant la jonction).
        drop(p);
    }

    #[test]
    fn une_demande_d_image_reveille_le_fil() {
        let mut p = Partage::new(false);
        p.demarrer("test-demande", |valeur, signaux| {
            while !signaux.arret.load(Ordering::Relaxed) {
                let mut g = valeur.lock();
                if signaux.demande_image.load(Ordering::Relaxed) {
                    *g = true;
                }
                // Long délai : seule la notification peut réveiller le fil à temps.
                signaux.reveil.wait_for(&mut g, Duration::from_secs(5));
            }
        });
        p.rendre();
        std::thread::sleep(Duration::from_millis(20));
        let debut = std::time::Instant::now();
        p.demander_image(true);
        loop {
            p.prendre();
            let vu = *p;
            p.rendre();
            if vu {
                break;
            }
            assert!(debut.elapsed() < Duration::from_secs(2), "le fil n'a pas été réveillé");
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}
