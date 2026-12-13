//! Style maison de l'interface : couleurs nommées, arrondis, espacements et tailles de texte.
//!
//! **Pourquoi un module à part** : avant lui, les couleurs étaient écrites en dur là où on les
//! dessinait (le rouge des erreurs, le bleu du repère d'insertion de la playlist…), et le thème
//! sombre était celui d'egui, gris neutre. Ici, chaque teinte a un nom ; changer l'accent ou le
//! fond se fait en un seul endroit, et la barre de lecture, l'accueil et la playlist suivent.
//!
//! Le style est posé **seulement quand il change** (voir `App::update_tour`) : le reposer à
//! chaque image coûterait une copie complète du `Style` d'egui sans rien apporter.

use egui::{Color32, CornerRadius, Margin, Shadow, Stroke, TextStyle, Vec2};

// --- Fonds ---

/// Fond de la fenêtre (zone centrale, accueil).
pub const FOND_FENETRE: Color32 = Color32::from_rgb(0x0B, 0x0D, 0x11);
/// Fond des panneaux : barre de menus, volet playlist, fenêtres flottantes.
pub const PANNEAU: Color32 = Color32::from_rgb(0x12, 0x15, 0x1B);
/// Trait de séparation entre panneaux, contour des fenêtres.
pub const SEPARATEUR: Color32 = Color32::from_rgb(0x1E, 0x23, 0x2C);
/// Zone « extrême » : champs de saisie, carte d'accueil.
pub const ZONE_EXTREME: Color32 = Color32::from_rgb(0x10, 0x13, 0x1A);
/// Fond très discret (rayures, zones à peine marquées).
pub const ZONE_DISCRETE: Color32 = Color32::from_rgb(0x15, 0x19, 0x21);

// --- Widgets ---

pub const WIDGET_INACTIF: Color32 = Color32::from_rgb(0x1C, 0x21, 0x2B);
pub const WIDGET_SURVOL: Color32 = Color32::from_rgb(0x25, 0x2B, 0x37);
pub const WIDGET_ACTIF: Color32 = Color32::from_rgb(0x2E, 0x35, 0x42);
/// Contour fin des boutons « en contour » et de la carte d'accueil.
pub const CONTOUR: Color32 = Color32::from_rgb(0x2E, 0x35, 0x42);

// --- Texte ---

pub const TEXTE: Color32 = Color32::from_rgb(0xE8, 0xEA, 0xF0);
pub const TEXTE_SECONDAIRE: Color32 = Color32::from_rgb(0x9A, 0xA1, 0xAE);
/// Texte posé sur l'accent (bouton plein, ligne sélectionnée) : foncé, pour le contraste.
pub const TEXTE_SUR_ACCENT: Color32 = Color32::from_rgb(0x0B, 0x12, 0x20);
/// Texte de la ligne en cours de la playlist.
pub const TEXTE_FORT: Color32 = Color32::WHITE;

// --- Accent ---

pub const ACCENT: Color32 = Color32::from_rgb(0x6E, 0x9B, 0xFF);
/// Accent survolé (bouton plein) : un cran plus clair.
pub const ACCENT_SURVOL: Color32 = Color32::from_rgb(0x8A, 0xAF, 0xFF);

// --- Barre de lecture flottante ---

/// Fond translucide de la barre : rgba(14, 17, 23, 0,86).
pub const BARRE_FOND: Color32 = Color32::from_rgba_unmultiplied_const(14, 17, 23, 219);
pub const BARRE_CONTOUR: Color32 = Color32::from_rgb(0x26, 0x2C, 0x37);
/// Fond de la piste de progression.
pub const PISTE_FOND: Color32 = Color32::from_rgb(0x2A, 0x30, 0x3B);
/// Partie déjà tamponnée (pré-cache) de la piste.
pub const PISTE_TAMPON: Color32 = Color32::from_rgb(0x3B, 0x43, 0x52);
/// Repères de chapitres : une encoche couleur du fond de la barre.
pub const PISTE_CHAPITRE: Color32 = Color32::from_rgb(14, 17, 23);
/// Pastille de vitesse.
pub const PASTILLE_FOND: Color32 = Color32::from_rgb(0x1C, 0x21, 0x2B);

// --- Accueil ---

/// Carré de l'icône de l'accueil.
pub const ICONE_ACCUEIL_FOND: Color32 = Color32::from_rgb(0x18, 0x20, 0x2E);
/// Carte d'accueil survolée par un fichier qu'on glisse.
pub const CARTE_DEPOT: Color32 = Color32::from_rgb(0x13, 0x1A, 0x27);

// --- Playlist ---

pub const LIGNE_COURANTE: Color32 = Color32::from_rgb(0x1C, 0x23, 0x33);
pub const LIGNE_SURVOL: Color32 = Color32::from_rgb(0x17, 0x1B, 0x23);

// --- Bandeaux ---

pub const ERREUR: Color32 = Color32::from_rgb(0xFF, 0x6B, 0x6B);

// --- Géométrie ---

pub const ARRONDI_WIDGET: u8 = 8;
pub const ARRONDI_FENETRE: u8 = 12;
/// Hauteur de la barre de menus.
pub const HAUTEUR_MENUS: f32 = 36.0;

/// Style complet : visuels (externes ou maison) + arrondis, espacements et tailles de texte.
///
/// `externe` : thème choisi par l'utilisateur (`theme.rs`). Il garde ses couleurs mais hérite
/// des arrondis et des espacements, pour que tous les thèmes aient la même forme.
pub fn style(sombre: bool, externe: Option<&crate::theme::Theme>) -> egui::Style {
    let mut style = egui::Style::default();
    style.visuals = match externe {
        Some(theme) => theme.visuals(),
        None if sombre => visuels_sombres(),
        None => visuels_clairs(),
    };
    formes(&mut style.visuals);
    espacements(&mut style.spacing);
    tailles_texte(&mut style);
    style
}

/// Thème sombre maison : fonds bleu nuit, accent bleu.
fn visuels_sombres() -> egui::Visuals {
    let mut v = egui::Visuals::dark();
    v.panel_fill = FOND_FENETRE;
    v.window_fill = PANNEAU;
    v.window_stroke = Stroke::new(1.0_f32, SEPARATEUR);
    v.extreme_bg_color = ZONE_EXTREME;
    v.faint_bg_color = ZONE_DISCRETE;
    v.code_bg_color = WIDGET_INACTIF;
    v.weak_text_color = Some(TEXTE_SECONDAIRE);
    v.error_fg_color = ERREUR;

    let w = &mut v.widgets;
    // Étiquettes, séparateurs, cadres de groupe.
    w.noninteractive.bg_fill = PANNEAU;
    w.noninteractive.weak_bg_fill = PANNEAU;
    w.noninteractive.bg_stroke = Stroke::new(1.0_f32, SEPARATEUR);
    w.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXTE);
    // Boutons, curseurs, cases au repos.
    w.inactive.bg_fill = WIDGET_INACTIF;
    w.inactive.weak_bg_fill = WIDGET_INACTIF;
    w.inactive.bg_stroke = Stroke::NONE;
    w.inactive.fg_stroke = Stroke::new(1.0_f32, TEXTE);
    // Survolés.
    w.hovered.bg_fill = WIDGET_SURVOL;
    w.hovered.weak_bg_fill = WIDGET_SURVOL;
    w.hovered.bg_stroke = Stroke::new(1.0_f32, CONTOUR);
    w.hovered.fg_stroke = Stroke::new(1.5_f32, TEXTE_FORT);
    w.hovered.expansion = 0.0;
    // Pressés.
    w.active.bg_fill = WIDGET_ACTIF;
    w.active.weak_bg_fill = WIDGET_ACTIF;
    w.active.bg_stroke = Stroke::new(1.0_f32, ACCENT);
    w.active.fg_stroke = Stroke::new(2.0_f32, TEXTE_FORT);
    w.active.expansion = 0.0;
    // Menu ouvert, liste déroulante dépliée.
    w.open.bg_fill = WIDGET_SURVOL;
    w.open.weak_bg_fill = WIDGET_SURVOL;
    w.open.bg_stroke = Stroke::new(1.0_f32, CONTOUR);
    w.open.fg_stroke = Stroke::new(1.0_f32, TEXTE);

    accent(&mut v);
    v
}

/// Thème clair : celui d'egui, avec le même accent (et, plus bas, les mêmes formes).
fn visuels_clairs() -> egui::Visuals {
    let mut v = egui::Visuals::light();
    accent(&mut v);
    v
}

/// Accent : sélection (texte foncé dessus), liens, partie remplie des curseurs.
fn accent(v: &mut egui::Visuals) {
    v.selection.bg_fill = ACCENT;
    v.selection.stroke = Stroke::new(1.0_f32, TEXTE_SUR_ACCENT);
    v.hyperlink_color = ACCENT;
    v.slider_trailing_fill = true;
}

/// Arrondis et ombres, communs à tous les thèmes (externes compris).
fn formes(v: &mut egui::Visuals) {
    let widget = CornerRadius::same(ARRONDI_WIDGET);
    for w in [
        &mut v.widgets.noninteractive,
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        w.corner_radius = widget;
    }
    v.window_corner_radius = CornerRadius::same(ARRONDI_FENETRE);
    v.menu_corner_radius = CornerRadius::same(ARRONDI_FENETRE);
    // Ombres douces : larges et peu opaques, plutôt que le trait sombre d'egui.
    v.window_shadow = Shadow {
        offset: [0, 8],
        blur: 28,
        spread: 0,
        color: Color32::from_black_alpha(if v.dark_mode { 110 } else { 40 }),
    };
    v.popup_shadow = Shadow {
        offset: [0, 4],
        blur: 16,
        spread: 0,
        color: Color32::from_black_alpha(if v.dark_mode { 90 } else { 30 }),
    };
}

fn espacements(s: &mut egui::style::Spacing) {
    s.item_spacing = Vec2::new(8.0, 6.0);
    s.button_padding = Vec2::new(10.0, 6.0);
    s.interact_size.y = 28.0;
    s.menu_margin = Margin::same(8);
    s.window_margin = Margin::same(12);
    s.slider_rail_height = 4.0;
}

fn tailles_texte(style: &mut egui::Style) {
    use egui::{FontFamily, FontId};
    let tailles = [
        (TextStyle::Small, 12.0, FontFamily::Proportional),
        (TextStyle::Body, 14.0, FontFamily::Proportional),
        (TextStyle::Button, 14.0, FontFamily::Proportional),
        (TextStyle::Heading, 20.0, FontFamily::Proportional),
        (TextStyle::Monospace, 13.0, FontFamily::Monospace),
    ];
    for (texte, taille, famille) in tailles {
        style.text_styles.insert(texte, FontId::new(taille, famille));
    }
}

/// Police des chiffres de la barre de lecture : chasse fixe, pour que « 01:23 » ne danse pas
/// d'une image à l'autre quand les chiffres changent.
pub fn police_chiffres() -> egui::FontId {
    egui::FontId::monospace(13.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn le_theme_maison_pose_fonds_accent_et_formes() {
        let s = style(true, None);
        assert_eq!(s.visuals.panel_fill, FOND_FENETRE);
        assert_eq!(s.visuals.window_fill, PANNEAU);
        assert_eq!(s.visuals.selection.bg_fill, ACCENT);
        assert_eq!(s.visuals.widgets.inactive.corner_radius, CornerRadius::same(8));
        assert_eq!(s.visuals.window_corner_radius, CornerRadius::same(12));
        assert_eq!(s.spacing.interact_size.y, 28.0);
        assert_eq!(s.text_styles[&TextStyle::Heading].size, 20.0);
    }

    #[test]
    fn le_clair_garde_egui_et_un_theme_externe_ses_couleurs() {
        let clair = style(false, None);
        assert_eq!(clair.visuals.panel_fill, egui::Visuals::light().panel_fill);
        assert_eq!(clair.visuals.selection.bg_fill, ACCENT);
        assert_eq!(clair.visuals.menu_corner_radius, CornerRadius::same(12));

        let theme = crate::theme::Theme::lire(crate::theme::Theme::EXEMPLE).unwrap();
        let externe = style(true, Some(&theme));
        assert_eq!(externe.visuals.panel_fill, Color32::from_rgb(0x1B, 0x1D, 0x2A));
        // Les formes sont héritées, les couleurs non.
        assert_eq!(externe.visuals.widgets.hovered.corner_radius, CornerRadius::same(8));
        assert_eq!(externe.spacing.button_padding, Vec2::new(10.0, 6.0));
    }
}
