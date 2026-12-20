//! Anti-veille — empêcher l'extinction de l'écran et la mise en veille pendant la lecture.
//!
//! **Le besoin.** Un film ne produit ni clic ni frappe : sans précaution, le bureau croit la
//! session inactive, assombrit puis éteint l'écran, verrouille la session, voire met la machine
//! en veille au milieu de la lecture. Une musique ou une radio en fond a le même souci pour la
//! veille de la machine. Tant que le lecteur **lit** (fichier vidéo, audio ou flux réseau), on
//! demande donc au bureau de ne rien faire ; en pause, à l'arrêt, en fin de lecture et à la
//! fermeture, on relâche la demande.
//!
//! **Par où.** Le bureau n'écoute que D-Bus (`zbus`, déjà présent pour MPRIS) :
//!
//! 1. **Directement** : `org.freedesktop.ScreenSaver.Inhibit` (verrouillage, assombrissement,
//!    extinction de l'écran) et `org.freedesktop.PowerManagement.Inhibit` (veille de la
//!    machine). KDE Plasma les fournit tous deux (KWin et PowerDevil) ; c'est la voie la mieux
//!    respectée sous Plasma, et celle des lecteurs établis.
//! 2. **À défaut**, le portail `org.freedesktop.portal.Inhibit` (drapeaux « veille » +
//!    « inactivité ») : il couvre GNOME et les paquets Flatpak, où les services directs
//!    manquent ou sont filtrés.
//!
//! **Sans figer l'interface.** Un appel D-Bus prend quelques millisecondes, davantage si un
//! service tarde : l'interface ne fait que déposer l'état voulu, un fil `rmplayer-veille`
//! exécute les appels. Les changements rapprochés (pause/lecture répétées) sont fusionnés :
//! seul le dernier état compte.
//!
//! **Si le processus meurt** sans relâcher, rien n'est perdu : KWin, PowerDevil et le portail
//! lient l'inhibition à la connexion D-Bus et la retirent quand elle disparaît.

use std::collections::HashMap;
use std::sync::mpsc;

use zbus::blocking::Connection;
use zbus::zvariant::{OwnedObjectPath, Value};

/// Nom présenté au bureau (applet batterie de Plasma : « RMPlayer empêche… »).
const APPLICATION: &str = "RMPlayer";
/// Raison affichée par le bureau.
const RAISON: &str = "Lecture en cours";

/// Drapeaux du portail : 4 = mise en veille, 8 = session inactive (écran).
const PORTAIL_VEILLE_ET_INACTIVITE: u32 = 4 | 8;

/// Ce que l'interface demande : relâché, ou bloqué pour une lecture.
///
/// Fonction pure, pour être testée sans bus : on bloque seulement quand le réglage est actif
/// **et** que le lecteur lit vraiment (pas en pause, pas à l'arrêt, pas en chargement).
pub fn doit_bloquer(reglage_actif: bool, en_lecture: bool) -> bool {
    reglage_actif && en_lecture
}

/// Garde de l'anti-veille, tenue par l'interface.
///
/// `definir` ne coûte rien quand l'état ne change pas (cas de presque tous les tours
/// d'interface) ; le fil n'est créé qu'au premier blocage demandé.
pub struct AntiVeille {
    envoi: Option<mpsc::Sender<bool>>,
    /// Dernier état demandé au fil.
    demande: bool,
}

impl Default for AntiVeille {
    fn default() -> Self {
        Self::new()
    }
}

impl AntiVeille {
    pub fn new() -> Self {
        Self {
            envoi: None,
            demande: false,
        }
    }

    /// Demande (ou relâche) le blocage. N'envoie rien si l'état ne change pas.
    pub fn definir(&mut self, bloquer: bool) {
        if bloquer == self.demande {
            return;
        }
        self.demande = bloquer;
        if self.envoi.is_none() {
            if !bloquer {
                return;
            }
            let (tx, rx) = mpsc::channel::<bool>();
            match std::thread::Builder::new()
                .name("rmplayer-veille".into())
                .spawn(move || boucle(rx))
            {
                Ok(_) => self.envoi = Some(tx),
                Err(e) => {
                    tracing::warn!("Anti-veille : fil impossible à créer ({e})");
                    return;
                }
            }
        }
        if let Some(tx) = &self.envoi {
            let _ = tx.send(bloquer);
        }
    }
}

impl Drop for AntiVeille {
    /// À la fermeture : relâcher, puis fermer le canal (le fil s'arrête de lui-même). On
    /// n'attend pas le fil : si le processus se termine avant, le bus retire l'inhibition
    /// avec la connexion.
    fn drop(&mut self) {
        if let Some(tx) = self.envoi.take() {
            if self.demande {
                let _ = tx.send(false);
            }
        }
    }
}

/// Inhibition en cours, de quoi la lever.
#[derive(Debug)]
enum Jeton {
    /// Services directs : jeton de l'écran (ScreenSaver) et de l'énergie (PowerManagement).
    Direct {
        ecran: Option<u32>,
        energie: Option<u32>,
    },
    /// Portail : objet `Request` à fermer.
    Portail(OwnedObjectPath),
}

/// Fil de travail : applique le dernier état reçu.
fn boucle(rx: mpsc::Receiver<bool>) {
    let mut connexion: Option<Connection> = None;
    let mut jeton: Option<Jeton> = None;
    let mut echec_signale = false;
    while let Ok(mut voulu) = rx.recv() {
        // Fusion des changements rapprochés : seul le dernier compte.
        while let Ok(suivant) = rx.try_recv() {
            voulu = suivant;
        }
        if voulu == jeton.is_some() {
            continue;
        }
        if connexion.is_none() {
            match Connection::session() {
                Ok(c) => connexion = Some(c),
                Err(e) => {
                    if !echec_signale {
                        tracing::warn!("Anti-veille indisponible : bus de session absent ({e})");
                        echec_signale = true;
                    }
                    continue;
                }
            }
        }
        let Some(c) = connexion.as_ref() else { continue };
        if voulu {
            jeton = bloquer(c);
            match &jeton {
                Some(j) => tracing::info!("Anti-veille : écran et veille bloqués ({j:?})"),
                None if !echec_signale => {
                    tracing::warn!("Anti-veille : aucun service du bureau n'a accepté");
                    echec_signale = true;
                }
                None => {}
            }
        } else if let Some(j) = jeton.take() {
            relacher(c, j);
            tracing::info!("Anti-veille : relâchée");
        }
    }
    // Canal fermé (fermeture du lecteur) : relâcher ce qui reste.
    if let (Some(c), Some(j)) = (connexion.as_ref(), jeton.take()) {
        relacher(c, j);
    }
}

fn bloquer(c: &Connection) -> Option<Jeton> {
    let ecran = inhiber_u32(
        c,
        "org.freedesktop.ScreenSaver",
        "/org/freedesktop/ScreenSaver",
        "org.freedesktop.ScreenSaver",
    );
    if ecran.is_some() {
        // La veille de la machine est un second service ; son absence n'annule pas le blocage
        // de l'écran (déjà le plus visible des deux).
        let energie = inhiber_u32(
            c,
            "org.freedesktop.PowerManagement",
            "/org/freedesktop/PowerManagement/Inhibit",
            "org.freedesktop.PowerManagement.Inhibit",
        );
        return Some(Jeton::Direct { ecran, energie });
    }
    inhiber_portail(c).map(Jeton::Portail)
}

fn inhiber_u32(c: &Connection, service: &str, chemin: &str, interface: &str) -> Option<u32> {
    let reponse = c
        .call_method(Some(service), chemin, Some(interface), "Inhibit", &(APPLICATION, RAISON))
        .map_err(|e| tracing::debug!("Anti-veille : {interface} refusé ({e})"))
        .ok()?;
    reponse.body().deserialize::<u32>().ok()
}

fn inhiber_portail(c: &Connection) -> Option<OwnedObjectPath> {
    let mut options: HashMap<&str, Value> = HashMap::new();
    options.insert("reason", Value::from(RAISON));
    let reponse = c
        .call_method(
            Some("org.freedesktop.portal.Desktop"),
            "/org/freedesktop/portal/desktop",
            Some("org.freedesktop.portal.Inhibit"),
            "Inhibit",
            // Fenêtre parente inconnue ("") : le portail l'accepte.
            &("", PORTAIL_VEILLE_ET_INACTIVITE, options),
        )
        .map_err(|e| tracing::debug!("Anti-veille : portail refusé ({e})"))
        .ok()?;
    reponse.body().deserialize::<OwnedObjectPath>().ok()
}

fn relacher(c: &Connection, jeton: Jeton) {
    match jeton {
        Jeton::Direct { ecran, energie } => {
            if let Some(j) = ecran {
                let _ = c.call_method(
                    Some("org.freedesktop.ScreenSaver"),
                    "/org/freedesktop/ScreenSaver",
                    Some("org.freedesktop.ScreenSaver"),
                    "UnInhibit",
                    &(j,),
                );
            }
            if let Some(j) = energie {
                let _ = c.call_method(
                    Some("org.freedesktop.PowerManagement"),
                    "/org/freedesktop/PowerManagement/Inhibit",
                    Some("org.freedesktop.PowerManagement.Inhibit"),
                    "UnInhibit",
                    &(j,),
                );
            }
        }
        Jeton::Portail(chemin) => {
            let _ = c.call_method(
                Some("org.freedesktop.portal.Desktop"),
                chemin.as_str(),
                Some("org.freedesktop.portal.Request"),
                "Close",
                &(),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn on_ne_bloque_qu_en_lecture_et_si_le_reglage_est_actif() {
        assert!(doit_bloquer(true, true));
        assert!(!doit_bloquer(true, false), "pause, arrêt, chargement : relâché");
        assert!(!doit_bloquer(false, true), "réglage coupé : jamais");
        assert!(!doit_bloquer(false, false));
    }

    #[test]
    fn pas_de_fil_tant_qu_aucun_blocage_n_est_demande() {
        let mut a = AntiVeille::new();
        a.definir(false);
        assert!(a.envoi.is_none(), "relâcher sans avoir bloqué ne crée pas de fil");
        assert!(!a.demande);
    }

    /// Essai réel sur le bus de session (KDE Plasma) : l'inhibition apparaît dans la liste de
    /// PowerDevil (après son délai de 5 s), puis disparaît. Ignoré par défaut (exige une session graphique) :
    /// `cargo test --release veille -- --ignored`.
    #[test]
    #[ignore]
    fn l_inhibition_apparait_puis_disparait_chez_powerdevil() {
        fn inhibitions() -> String {
            let c = Connection::session().expect("bus de session");
            let r = c
                .call_method(
                    Some("org.kde.Solid.PowerManagement"),
                    "/org/kde/Solid/PowerManagement/PolicyAgent",
                    Some("org.kde.Solid.PowerManagement.PolicyAgent"),
                    "ListInhibitions",
                    &(),
                )
                .expect("PolicyAgent");
            let liste: Vec<Vec<String>> = r.body().deserialize().expect("aas");
            format!("{liste:?}")
        }
        // PowerDevil n'applique une inhibition qu'après **5 s** (pour ignorer les pauses
        // brèves) ; la levée, elle, est immédiate.
        let delai_powerdevil = std::time::Duration::from_millis(6_500);
        let court = std::time::Duration::from_millis(500);
        let mut a = AntiVeille::new();
        a.definir(true);
        std::thread::sleep(delai_powerdevil);
        let pendant = inhibitions();
        assert!(pendant.contains(RAISON), "pendant la lecture : {pendant}");
        a.definir(false);
        std::thread::sleep(court);
        let apres = inhibitions();
        assert!(!apres.contains(RAISON), "après la pause : {apres}");
        a.definir(true);
        std::thread::sleep(delai_powerdevil);
        assert!(inhibitions().contains(RAISON), "reprise de la lecture");
        drop(a);
        std::thread::sleep(court);
        let fermeture = inhibitions();
        assert!(!fermeture.contains(RAISON), "après la fermeture : {fermeture}");
    }
}
