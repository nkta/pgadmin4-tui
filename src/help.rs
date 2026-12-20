//! Aide intégrée plein écran (`F1`) listant tous les raccourcis de l'application.
//!
//! Source unique de vérité : la table statique [`SHORTCUTS`], regroupée par contexte
//! ([`HelpGroup`]). À l'ouverture via `F1`, la vue se positionne directement sur le
//! groupe correspondant au focus courant.

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph};

use crate::app::{Focus, View};

/// Contexte / catégorie d'un raccourci dans le panneau d'aide.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelpGroup {
    Global,
    Tree,
    Editor,
    Results,
    Dashboard,
    Tabs,
    Files,
    Modals,
    /// Raccourcis personnels lus dans `keys.toml` (groupe absent s'il n'y en a pas).
    Custom,
}

impl HelpGroup {
    /// Ordre d'affichage des groupes dans le panneau d'aide.
    pub const ALL: &'static [HelpGroup] = &[
        HelpGroup::Global,
        HelpGroup::Tree,
        HelpGroup::Editor,
        HelpGroup::Results,
        HelpGroup::Dashboard,
        HelpGroup::Tabs,
        HelpGroup::Files,
        HelpGroup::Modals,
        HelpGroup::Custom,
    ];

    /// Titre affiché pour l'en-tête du groupe.
    pub fn title(self) -> &'static str {
        match self {
            HelpGroup::Global => "Global",
            HelpGroup::Tree => "Arbre (Navigateur)",
            HelpGroup::Editor => "Éditeur SQL",
            HelpGroup::Results => "Résultats",
            HelpGroup::Dashboard => "Tableau de bord",
            HelpGroup::Tabs => "Onglets",
            HelpGroup::Files => "Fichiers SQL",
            HelpGroup::Modals => "Modales et panneaux",
            HelpGroup::Custom => "Raccourcis personnels (keys.toml)",
        }
    }

    /// Détermine le groupe contextuel à afficher en priorité selon le focus courant.
    pub fn from_context(focus: Focus, view: View) -> Self {
        match (focus, view) {
            (Focus::Tree, _) => HelpGroup::Tree,
            (Focus::Editor, _) => HelpGroup::Editor,
            (Focus::Results, View::Dashboard) => HelpGroup::Dashboard,
            (Focus::Results, View::Query) => HelpGroup::Results,
        }
    }
}

/// Entrée statique de la table des raccourcis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shortcut {
    pub group: HelpGroup,
    pub keys: &'static str,
    pub description: &'static str,
}

/// Raccourcis personnels (`keys.toml`), enregistrés une fois au démarrage.
static CUSTOM: std::sync::OnceLock<Vec<Shortcut>> = std::sync::OnceLock::new();

/// Enregistre les raccourcis personnels « touche tapée → touche d'origine » pour l'aide F1.
/// Appelé une seule fois au démarrage (les chaînes vivent jusqu'à la fin du programme).
pub fn set_custom_shortcuts(entries: Vec<(String, String)>) {
    let list = entries
        .into_iter()
        .map(|(from, to)| Shortcut {
            group: HelpGroup::Custom,
            keys: Box::leak(from.into_boxed_str()),
            description: Box::leak(format!("Agit comme {to}").into_boxed_str()),
        })
        .collect();
    let _ = CUSTOM.set(list);
}

/// Tous les raccourcis : table statique puis raccourcis personnels.
fn all_shortcuts() -> impl Iterator<Item = &'static Shortcut> {
    SHORTCUTS.iter().chain(CUSTOM.get().into_iter().flatten())
}

/// Table unique de tous les raccourcis clavier de l'application.
pub const SHORTCUTS: &[Shortcut] = &[
    // ---------- Global ----------
    Shortcut {
        group: HelpGroup::Global,
        keys: "F1",
        description: "Ouvrir / fermer l'aide intégrée (positionnée sur le contexte courant)",
    },
    Shortcut {
        group: HelpGroup::Global,
        keys: "F11",
        description: "Préférences : thème, lignes max., délais des requêtes et des verrous, souris",
    },
    Shortcut {
        group: HelpGroup::Global,
        keys: "Souris : clic",
        description: "Choisir un panneau, un nœud, un onglet, une cellule ; placer le curseur dans l'éditeur",
    },
    Shortcut {
        group: HelpGroup::Global,
        keys: "Souris : flèche ▸/▾",
        description: "Déplier ou replier un nœud de l'arbre",
    },
    Shortcut {
        group: HelpGroup::Global,
        keys: "Souris : double-clic",
        description: "Arbre : comme Entrée ; grille : voir la valeur de la cellule",
    },
    Shortcut {
        group: HelpGroup::Global,
        keys: "Souris : glisser un bord",
        description: "Bord droit de l'arbre ou bord bas de l'éditeur : redimensionner les panneaux",
    },
    Shortcut {
        group: HelpGroup::Global,
        keys: "Souris : fenêtres",
        description: "Clic sur un champ, une case, un choix, un onglet ou une ligne de liste (F4, droits, maintenance, sauvegarde, import…) ; double-clic = Entrée ; clic dehors ferme aide, listes et visionneuse",
    },
    Shortcut {
        group: HelpGroup::Global,
        keys: "Souris : clic droit · Maj+F10",
        description: "Menu contextuel des actions (arbre, session du tableau de bord, table de l'ERD)",
    },
    Shortcut {
        group: HelpGroup::Global,
        keys: "Souris : molette",
        description: "Défiler l'arbre, l'éditeur, la grille, l'aide et les listes ; Shift+glisser pour sélectionner du texte",
    },
    Shortcut {
        group: HelpGroup::Global,
        keys: "F12",
        description: "Changer de thème de couleurs (moderne → sombre → clair → contraste)",
    },
    Shortcut {
        group: HelpGroup::Global,
        keys: "Tab",
        description: "Changer de zone (arbre → requête → résultats)",
    },
    Shortcut {
        group: HelpGroup::Global,
        keys: "F5",
        description: "Exécuter tout le script ou la sélection active (éditeur / résultats) · rafraîchir le nœud (arbre)",
    },
    Shortcut {
        group: HelpGroup::Global,
        keys: "Ctrl+Entrée / Alt+Entrée",
        description: "Exécuter uniquement l'instruction sous le curseur (ou la sélection active)",
    },
    Shortcut {
        group: HelpGroup::Global,
        keys: "F7",
        description: "Plan d'exécution estimé (EXPLAIN) sur la sélection ou l'instruction sous le curseur",
    },
    Shortcut {
        group: HelpGroup::Global,
        keys: "F8 / Maj+F7",
        description: "Plan d'exécution réel (EXPLAIN ANALYZE, BUFFERS, rollback garanti) sur la sélection ou le curseur",
    },
    Shortcut {
        group: HelpGroup::Global,
        keys: "F3",
        description: "Ouvrir / fermer l'historique des requêtes",
    },
    Shortcut {
        group: HelpGroup::Global,
        keys: "d",
        description: "Ouvrir / fermer le tableau de bord (hors éditeur)",
    },
    Shortcut {
        group: HelpGroup::Global,
        keys: "Échap",
        description: "Annuler la requête en cours, sinon quitter l'éditeur",
    },
    Shortcut {
        group: HelpGroup::Global,
        keys: "q / Ctrl+C",
        description: "Quitter l'application (confirmation si au moins un onglet est modifié)",
    },
    // ---------- Arbre (Navigateur) ----------
    Shortcut {
        group: HelpGroup::Tree,
        keys: "↑ / ↓ (k / j)",
        description: "Déplacer la sélection dans l'arbre",
    },
    Shortcut {
        group: HelpGroup::Tree,
        keys: "→ / ← (l / h)",
        description: "Déplier / replier un nœud (ou remonter au parent)",
    },
    Shortcut {
        group: HelpGroup::Tree,
        keys: "Entrée",
        description: "Aperçu 100 lignes (table, partition, table étrangère, vue, séquence) · DDL/définition · déplier",
    },
    Shortcut {
        group: HelpGroup::Tree,
        keys: "/",
        description: "Rechercher des objets dans la base courante",
    },
    Shortcut {
        group: HelpGroup::Tree,
        keys: "n / N",
        description: "Résultat suivant / précédent de la dernière recherche (autres nœuds)",
    },
    Shortcut {
        group: HelpGroup::Tree,
        keys: "A",
        description: "Ajouter un serveur dans config.toml (TLS, tunnel SSH ou AWS SSM, password_command)",
    },
    Shortcut {
        group: HelpGroup::Tree,
        keys: "E",
        description: "Modifier les propriétés du serveur sélectionné (TLS, lecture seule, tunnel SSH)",
    },
    Shortcut {
        group: HelpGroup::Tree,
        keys: "X",
        description: "Déconnecter le serveur sélectionné (connexions PostgreSQL et tunnel SSH ou SSM)",
    },
    Shortcut {
        group: HelpGroup::Tree,
        keys: "B",
        description: "Déboguer la fonction PL/pgSQL sélectionnée (pldbgapi) : direct ou indirect",
    },
    Shortcut {
        group: HelpGroup::Tree,
        keys: "Débogueur",
        description: "F7/i entrer · F8/o passer · F5/c continuer · F9/b point d'arrêt · Tab panneau · Entrée modifier une variable / choisir un cadre · Échap arrêter · r relancer · souris : clic sur une ligne (gouttière = point d'arrêt), sur la barre d'aide",
    },
    Shortcut {
        group: HelpGroup::Tree,
        keys: "J",
        description: "pgAgent : tâches planifiées du serveur (créer, modifier, activer, lancer, historique)",
    },
    Shortcut {
        group: HelpGroup::Tree,
        keys: "pgAgent",
        description: "n nouveau · F4/Entrée modifier · Espace activer · r lancer maintenant · Suppr supprimer · →/← liste/détail · 1-4 onglet · i installer l'extension · souris : clic sur les listes, onglets, barre d'aide",
    },
    Shortcut {
        group: HelpGroup::Tree,
        keys: "Suppr",
        description: "Retirer le serveur de config.toml ou supprimer l'objet (DROP … [CASCADE])",
    },
    Shortcut {
        group: HelpGroup::Tree,
        keys: "n",
        description: "Créer un objet selon le nœud : base, schéma, table, colonne ; sur un dossier : vue, vue mat., fonction/procédure, séquence, index, contrainte, trigger, type, domaine, extension",
    },
    Shortcut {
        group: HelpGroup::Tree,
        keys: "F2",
        description: "Renommer l'objet (table, colonne de table, schéma) avec aperçu SQL",
    },
    Shortcut {
        group: HelpGroup::Tree,
        keys: "F4",
        description: "Modifier les propriétés de tout objet (table, colonne, fonction, vue, séquence, index, trigger, contrainte, règle, politique, domaine, type, collation, FTS, table étrangère, extension, tablespace, FDW, serveur, mappage, publication, abonnement, trigger d'événement, rôle, base, schéma) : SQL des seules différences, Ctrl+S exécute",
    },
    Shortcut {
        group: HelpGroup::Tree,
        keys: "s",
        description: "DDL complet (table, partition, rôle, extension, type, domaine, collation, FTS, publication, abonnement, tablespace, trigger d'év., table étr., FDW, serveur étr., mappage) ou définition SQL",
    },
    Shortcut {
        group: HelpGroup::Tree,
        keys: "p",
        description: "Propriétés de l'objet sélectionné (tous les objets de l'arbre : tables, rôles, collations, FTS, publications, abonnements, FDW, serveurs étrangers, mappages…)",
    },
    Shortcut {
        group: HelpGroup::Tree,
        keys: "S",
        description: "Statistiques détaillées (serveur, base, schéma, dossier ou objet)",
    },
    Shortcut {
        group: HelpGroup::Tree,
        keys: "D",
        description: "Dépendances (« Dépend de » et « Dépendants ») de l'objet sélectionné",
    },
    Shortcut {
        group: HelpGroup::Tree,
        keys: "Ctrl+D",
        description: "Schema Diff : comparer le schéma sélectionné avec un autre schéma",
    },
    Shortcut {
        group: HelpGroup::Tree,
        keys: "r",
        description: "Diagramme ERD modifiable du schéma ou de la table (+ voisines FK)",
    },
    Shortcut {
        group: HelpGroup::Tree,
        keys: "g",
        description: "Droits (ACL décodés) sur table, vue, séquence, fonction, schéma ou base",
    },
    Shortcut {
        group: HelpGroup::Tree,
        keys: "G",
        description: "Assistant GRANT / REVOKE sur table, vue, séquence, fonction, schéma ou base",
    },
    Shortcut {
        group: HelpGroup::Tree,
        keys: "c",
        description: "Colonnes en détail d'une table ou d'une vue",
    },
    Shortcut {
        group: HelpGroup::Tree,
        keys: "b",
        description: "Sauvegarde (pg_dump) d'une base, d'un schéma ou d'une table",
    },
    Shortcut {
        group: HelpGroup::Tree,
        keys: "R",
        description: "Restauration (pg_restore ou psql -f) sur une base",
    },
    Shortcut {
        group: HelpGroup::Tree,
        keys: "I",
        description: "Importer un fichier CSV / TSV / texte dans la table (COPY FROM STDIN)",
    },
    Shortcut {
        group: HelpGroup::Tree,
        keys: "M",
        description: "Maintenance (VACUUM, ANALYZE, REINDEX, CLUSTER, REFRESH MATVIEW) sur base, schéma, table, vue matérialisée ou index",
    },
    Shortcut {
        group: HelpGroup::Tree,
        keys: "P",
        description: "Console psql sur la base sélectionnée (interface suspendue, \\q ou Ctrl+D pour revenir)",
    },
    Shortcut {
        group: HelpGroup::Tree,
        keys: "F5",
        description: "Rafraîchir le nœud déplié et le catalogue d'autocomplétion",
    },
    // ---------- Éditeur SQL ----------
    Shortcut {
        group: HelpGroup::Editor,
        keys: "F5",
        description: "Exécuter tout le script ou la sélection active (résultats multiples + Messages)",
    },
    Shortcut {
        group: HelpGroup::Editor,
        keys: "Ctrl+Entrée / Alt+Entrée",
        description: "Exécuter uniquement l'instruction sous le curseur (ou la sélection active)",
    },
    Shortcut {
        group: HelpGroup::Editor,
        keys: "Alt+PageUp / Alt+PageDown",
        description: "Passer au résultat précédent / suivant (ou Messages) d'un script multi-instructions",
    },
    Shortcut {
        group: HelpGroup::Editor,
        keys: "F7",
        description: "Plan d'exécution estimé (EXPLAIN) sur la sélection ou l'instruction sous le curseur",
    },
    Shortcut {
        group: HelpGroup::Editor,
        keys: "F8 / Maj+F7",
        description: "Plan d'exécution réel (EXPLAIN ANALYZE, BUFFERS) sur la sélection ou le curseur",
    },
    Shortcut {
        group: HelpGroup::Editor,
        keys: "Ctrl+F",
        description: "Chercher (Entrée/↓ suivant, ↑ précédent, Alt+R regex, Alt+C casse, Échap fermer)",
    },
    Shortcut {
        group: HelpGroup::Editor,
        keys: "Ctrl+R",
        description: "Chercher / remplacer (Tab champ, Entrée remplacer et suivant, Ctrl+A tout remplacer ; $1 en regex)",
    },
    Shortcut {
        group: HelpGroup::Editor,
        keys: "Ctrl+G",
        description: "Aller à la ligne (ligne ou ligne:colonne)",
    },
    Shortcut {
        group: HelpGroup::Editor,
        keys: "Ctrl+/",
        description: "Commenter / décommenter la ligne courante ou les lignes sélectionnées (-- )",
    },
    Shortcut {
        group: HelpGroup::Editor,
        keys: "Ctrl+Z (ou Ctrl+U) / Alt+Z",
        description: "Annuler / rétablir la dernière modification",
    },
    Shortcut {
        group: HelpGroup::Editor,
        keys: "Ctrl+B",
        description: "Favoris : Entrée charger · Alt+Entrée insérer · Ctrl+A ajouter la sélection · F2 renommer · Suppr ×2 supprimer",
    },
    Shortcut {
        group: HelpGroup::Editor,
        keys: "Alt+F",
        description: "Formater le SQL de l'éditeur (ou uniquement la sélection active)",
    },
    Shortcut {
        group: HelpGroup::Editor,
        keys: "Alt+M puis 1..9 / Ctrl+Alt+1 à Ctrl+Alt+9",
        description: "Exécuter la macro SQL 1 à 9 dans l'onglet courant ($SELECTION$ remplacé)",
    },
    Shortcut {
        group: HelpGroup::Editor,
        keys: "Alt+0",
        description: "Ouvrir le gestionnaire de macros SQL (liste, éditer, supprimer, enregistrer)",
    },
    Shortcut {
        group: HelpGroup::Editor,
        keys: "Ctrl+Espace / Ctrl+N",
        description: "Ouvrir l'autocomplétion SQL (↑/↓ choisir, Entrée/Tab insérer, Échap fermer)",
    },
    Shortcut {
        group: HelpGroup::Editor,
        keys: "Tab",
        description: "Compléter après un mot partiel ou un point (alias.), sinon passer aux Résultats",
    },
    Shortcut {
        group: HelpGroup::Editor,
        keys: "Ctrl+O",
        description: "Ouvrir un fichier .sql dans l'onglet courant",
    },
    Shortcut {
        group: HelpGroup::Editor,
        keys: "Ctrl+S",
        description: "Enregistrer le fichier SQL courant",
    },
    Shortcut {
        group: HelpGroup::Editor,
        keys: "Alt+S",
        description: "Enregistrer sous un nouveau chemin",
    },
    Shortcut {
        group: HelpGroup::Editor,
        keys: "Échap",
        description: "Fermer l'autocomplétion, annuler la requête en cours ou revenir à l'arbre",
    },
    // ---------- Résultats ----------
    Shortcut {
        group: HelpGroup::Results,
        keys: "↑ / ↓ (k / j)",
        description: "Déplacer la ligne sélectionnée",
    },
    Shortcut {
        group: HelpGroup::Results,
        keys: "← / → (h / l)",
        description: "Déplacer le curseur de cellule (défilement horizontal)",
    },
    Shortcut {
        group: HelpGroup::Results,
        keys: "PageUp / PageDown",
        description: "Défiler les résultats de 20 lignes",
    },
    Shortcut {
        group: HelpGroup::Results,
        keys: "Home / End",
        description: "Aller à la première / dernière ligne chargée (charge le lot suivant près de la fin)",
    },
    Shortcut {
        group: HelpGroup::Results,
        keys: "Ctrl+End",
        description: "Charger toutes les lignes restantes du curseur (limite max_rows) et aller à la fin",
    },
    Shortcut {
        group: HelpGroup::Results,
        keys: "Échap",
        description: "Fermer le curseur serveur ouvert ou interrompre le chargement (lignes chargées conservées)",
    },
    Shortcut {
        group: HelpGroup::Results,
        keys: "[ / ] (Alt+PageUp / Alt+PageDown)",
        description: "Résultat précédent / suivant (et panneau Messages) d'un script multi-instructions",
    },
    Shortcut {
        group: HelpGroup::Results,
        keys: "m",
        description: "Basculer entre la grille de résultats et le panneau Messages (INSERT, NOTICE, erreurs)",
    },
    Shortcut {
        group: HelpGroup::Results,
        keys: "Entrée",
        description: "Diff DDL dans l'éditeur (Schema Diff) · sélectionner l'objet dans l'arbre (dépendances D)",
    },
    Shortcut {
        group: HelpGroup::Results,
        keys: "s",
        description: "Générer le script SQL de migration (cible → source) dans un nouvel onglet (Schema Diff)",
    },
    Shortcut {
        group: HelpGroup::Results,
        keys: "v",
        description: "Ouvrir la visionneuse de cellule (texte multi-ligne, JSON indenté, XML)",
    },
    Shortcut {
        group: HelpGroup::Results,
        keys: "o",
        description: "Trier par la colonne courante (croissant ▲ → décroissant ▼ → ordre d'origine)",
    },
    Shortcut {
        group: HelpGroup::Results,
        keys: "f",
        description: "Filtrer les résultats (texte, col:texte, col=valeur, col:null)",
    },
    Shortcut { group: HelpGroup::Results, keys: "F", description: "Effacer le filtre actif" },
    Shortcut {
        group: HelpGroup::Results,
        keys: "C",
        description: "Copier la grille visible avec les en-têtes (TSV, collable dans un tableur)",
    },
    Shortcut {
        group: HelpGroup::Results,
        keys: "Coller (Ctrl+Maj+V)",
        description: "Coller des lignes TSV dans la table : aperçu, Espace exclut une colonne, Entrée insère (une transaction)",
    },
    Shortcut {
        group: HelpGroup::Results,
        keys: "L",
        description: "Mode lot : e / D s'accumulent sans être enregistrés",
    },
    Shortcut {
        group: HelpGroup::Results,
        keys: "Ctrl+S",
        description: "Mode lot : enregistrer toutes les modifications (une transaction)",
    },
    Shortcut {
        group: HelpGroup::Results,
        keys: "u / U",
        description: "Mode lot : annuler la dernière modification / tout abandonner",
    },
    Shortcut {
        group: HelpGroup::Results,
        keys: "e",
        description: "Éditer la cellule sélectionnée (Entrée valide, Ctrl+N met NULL, Échap annule)",
    },
    Shortcut {
        group: HelpGroup::Results,
        keys: "D",
        description: "Supprimer la ligne sélectionnée après confirmation (o / n)",
    },
    Shortcut {
        group: HelpGroup::Results,
        keys: "a / i",
        description: "Insérer une ligne (table avec clé primaire)",
    },
    Shortcut {
        group: HelpGroup::Results,
        keys: "x",
        description: "Exporter les lignes visibles (.csv, .tsv, .json, .md)",
    },
    Shortcut {
        group: HelpGroup::Results,
        keys: "y / Y",
        description: "Copier la cellule courante (y) ou la ligne courante en TSV (Y) dans le presse-papier",
    },
    // ---------- Tableau de bord ----------
    Shortcut {
        group: HelpGroup::Dashboard,
        keys: "d",
        description: "Ouvrir / fermer le tableau de bord",
    },
    Shortcut {
        group: HelpGroup::Dashboard,
        keys: "1 à 5",
        description: "Onglet du tableau de bord (Activité, Verrous, Tx préparées, Config, Réplication)",
    },
    Shortcut {
        group: HelpGroup::Dashboard,
        keys: "Entrée",
        description: "Détail complet de la session sélectionnée (Activité / Verrous)",
    },
    Shortcut {
        group: HelpGroup::Dashboard,
        keys: "K",
        description: "Annuler la requête de la session sélectionnée (pg_cancel_backend, confirmation o / n)",
    },
    Shortcut {
        group: HelpGroup::Dashboard,
        keys: "X",
        description: "Terminer la session sélectionnée (pg_terminate_backend, confirmation o / n)",
    },
    // ---------- Onglets ----------
    Shortcut {
        group: HelpGroup::Tabs,
        keys: "Ctrl+T",
        description: "Ouvrir un nouvel onglet de requête (sur la base du nœud sélectionné)",
    },
    Shortcut {
        group: HelpGroup::Editor,
        keys: "Ctrl+K",
        description: "Basculer auto-commit / transaction manuelle (TRANSACTION) sur l'onglet courant",
    },
    Shortcut {
        group: HelpGroup::Editor,
        keys: "F9",
        description: "Valider la transaction ouverte de l'onglet (COMMIT)",
    },
    Shortcut {
        group: HelpGroup::Editor,
        keys: "F10",
        description: "Annuler la transaction ouverte ou en erreur de l'onglet (ROLLBACK)",
    },
    Shortcut {
        group: HelpGroup::Tabs,
        keys: "Ctrl+W",
        description: "Fermer l'onglet courant (confirmation si modifié ou requête en cours ; jamais le dernier)",
    },
    Shortcut {
        group: HelpGroup::Tabs,
        keys: "Ctrl+PageDown / Ctrl+PageUp",
        description: "Onglet de requête suivant / précédent",
    },
    Shortcut {
        group: HelpGroup::Tabs,
        keys: "Alt+→ / Alt+←",
        description: "Onglet de requête suivant / précédent (repli terminal)",
    },
    Shortcut {
        group: HelpGroup::Tabs,
        keys: "Alt+1 à Alt+9",
        description: "Aller directement à l'onglet de requête n° 1 à 9",
    },
    // ---------- Fichiers SQL ----------
    Shortcut {
        group: HelpGroup::Files,
        keys: "Ctrl+O",
        description: "Ouvrir un fichier .sql dans l'onglet courant",
    },
    Shortcut {
        group: HelpGroup::Files,
        keys: "Ctrl+S",
        description: "Enregistrer le fichier courant (depuis l'éditeur)",
    },
    Shortcut {
        group: HelpGroup::Files,
        keys: "Alt+S",
        description: "Enregistrer sous un nouveau chemin (depuis l'éditeur)",
    },
    Shortcut {
        group: HelpGroup::Files,
        keys: "Tab / Maj+Tab",
        description: "Compléter ou parcourir les chemins dans l'invite de fichier",
    },
    Shortcut {
        group: HelpGroup::Files,
        keys: "Ctrl+U",
        description: "Vider le champ de chemin dans l'invite",
    },
    // ---------- Modales et panneaux ----------
    Shortcut {
        group: HelpGroup::Modals,
        keys: "Échap",
        description: "Annuler ou fermer la modale / le panneau actif",
    },
    Shortcut {
        group: HelpGroup::Modals,
        keys: "o / n",
        description: "Confirmer (o) ou annuler (n) une boîte de confirmation",
    },
    Shortcut {
        group: HelpGroup::Modals,
        keys: "Aide (F1)",
        description: "/ filtrer · ↑/↓/PageUp/PageDown défiler · Échap ou F1 fermer",
    },
    Shortcut {
        group: HelpGroup::Modals,
        keys: "Visionneuse (v)",
        description: "↑/↓/PageUp/PageDown/Home/End défiler · y copier (brut) · Y copier formaté · Échap fermer",
    },
    Shortcut {
        group: HelpGroup::Modals,
        keys: "Historique (F3)",
        description: "/ filtrer · ↑/↓ naviguer · Entrée recharger dans l'onglet · Échap ou F3 fermer",
    },
    Shortcut {
        group: HelpGroup::Modals,
        keys: "Plan EXPLAIN",
        description: "↑/↓ naviguer · Entrée détail du nœud · Échap fermer détail puis panneau",
    },
    Shortcut {
        group: HelpGroup::Modals,
        keys: "Recherche (/)",
        description: "↑/↓ choisir · Entrée sauter dans l'arbre · Ctrl+U vider · Échap fermer",
    },
    Shortcut {
        group: HelpGroup::Modals,
        keys: "Mot de passe / SSH",
        description: "Entrée valider · Tab/Espace ou Ctrl+S enregistrer dans ~/.pgpass (PG) · Ctrl+U vider · Échap annuler",
    },
    Shortcut {
        group: HelpGroup::Modals,
        keys: "Clé d'hôte SSH",
        description: "o / Entrée accepter l'empreinte SHA256 et enregistrer dans ~/.ssh/known_hosts · n / Échap refuser",
    },
    Shortcut {
        group: HelpGroup::Modals,
        keys: "Édition / Insertion",
        description: "↑/↓/Tab champ · Ctrl+N mettre NULL · Entrée/Ctrl+S valider · Échap annuler",
    },
    Shortcut {
        group: HelpGroup::Modals,
        keys: "Formulaires DDL",
        description: "Tab/↑/↓ champs · Ctrl+A/Ctrl+D colonnes · Ctrl+T suggestions · Espace cocher · PageUp/PageDown SQL · Ctrl+S exécuter",
    },
    Shortcut {
        group: HelpGroup::Modals,
        keys: "Assistant GRANT/REVOKE",
        description: "Tab sections · Espace cocher · Ctrl+A tout cocher · PageUp/PageDown SQL · Ctrl+S exécuter",
    },
    Shortcut {
        group: HelpGroup::Modals,
        keys: "Serveurs (A / E)",
        description: "Tab/↑/↓ champs (dont tunnel SSH) · Ctrl+U vider · Alt+←/→ couleur · Espace TLS / lecture seule · Ctrl+T tester · Ctrl+S enregistrer · Échap annuler",
    },
    Shortcut {
        group: HelpGroup::Modals,
        keys: "Sauvegarde / Restauration",
        description: "←/→/Espace format et options · Entrée/Ctrl+S lancer · ↑/↓ journaux · Échap annuler",
    },
    Shortcut {
        group: HelpGroup::Modals,
        keys: "Import CSV / TSV / texte (I)",
        description: "Tab compléter chemin (// racine) · ↑/↓/Tab champs · ←/→/Espace options et colonnes · Ctrl+T cycles · Ctrl+S importer · Échap annuler",
    },
    Shortcut {
        group: HelpGroup::Modals,
        keys: "Macros SQL (Alt+0)",
        description: "↑/↓ ou 1..9 choisir · Entrée/e éditer · F5/x exécuter · d/Suppr supprimer · Tab champ · Alt+F formater · Ctrl+S enregistrer · Échap fermer",
    },
    Shortcut {
        group: HelpGroup::Modals,
        keys: "Maintenance (M)",
        description: "Tab section · ↑/↓ option · ←/→/Espace modifier · PageUp/PageDown SQL · Ctrl+S/Entrée exécuter · Échap fermer/annuler",
    },
    Shortcut {
        group: HelpGroup::Modals,
        keys: "Diagramme ERD (r)",
        description: "↑↓←→/hjkl/PageUp/PageDown/Home défiler · +/- colonnes (mode compact) · Tab/Maj+Tab table · Entrée arbre · m Mermaid · t DOT · Échap fermer",
    },
    Shortcut {
        group: HelpGroup::Modals,
        keys: "ERD : édition",
        description: "a nouvelle table · c colonne · f relation (clé étrangère) · x supprimer · u annuler · g SQL des modifications · s SQL complet · Espace marquer · v n'afficher que les marquées · V tout",
    },
];

/// Ligne logique affichée dans le panneau d'aide.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HelpRow {
    Header { group: HelpGroup, count: usize },
    Entry(&'static Shortcut),
    Spacer,
}

/// État du panneau d'aide plein écran (`F1`).
#[derive(Debug, Default)]
pub struct HelpPanel {
    pub open: bool,
    pub filtering: bool,
    pub filter: String,
    pub scroll: usize,
    pub active_group: Option<HelpGroup>,
    last_view_height: usize,
}

impl HelpPanel {
    /// Ouvre le panneau d'aide positionné sur le groupe correspondant au contexte courant.
    pub fn open_for(&mut self, group: HelpGroup) {
        self.open = true;
        self.filtering = false;
        self.filter.clear();
        self.active_group = Some(group);
        let rows = build_rows("");
        self.scroll = group_offset(&rows, group);
    }

    /// Ferme le panneau d'aide.
    pub fn close(&mut self) {
        self.open = false;
        self.filtering = false;
    }

    /// Traite une touche lorsque le panneau d'aide est ouvert.
    pub fn on_key(&mut self, key: KeyEvent) {
        if key.code == KeyCode::F(1) {
            self.close();
            return;
        }
        if self.filtering {
            self.on_filter_key(key);
            return;
        }
        let max_scroll = self.max_scroll();
        let page = self.page_step();
        match key.code {
            KeyCode::Esc => self.close(),
            KeyCode::Char('/') => {
                self.filtering = true;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.scroll = self.scroll.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.scroll = (self.scroll + 1).min(max_scroll);
            }
            KeyCode::PageUp => {
                self.scroll = self.scroll.saturating_sub(page);
            }
            KeyCode::PageDown => {
                self.scroll = (self.scroll + page).min(max_scroll);
            }
            KeyCode::Home => {
                self.scroll = 0;
            }
            KeyCode::End => {
                self.scroll = max_scroll;
            }
            _ => {}
        }
    }

    fn on_filter_key(&mut self, key: KeyEvent) {
        let max_scroll = self.max_scroll();
        let page = self.page_step();
        match key.code {
            KeyCode::Esc => {
                self.filter.clear();
                self.filtering = false;
                self.scroll =
                    self.active_group.map(|g| group_offset(&build_rows(""), g)).unwrap_or(0);
            }
            KeyCode::Enter => {
                self.filtering = false;
            }
            KeyCode::Backspace => {
                self.filter.pop();
                self.scroll = 0;
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.filter.clear();
                self.scroll = 0;
            }
            KeyCode::Up => {
                self.scroll = self.scroll.saturating_sub(1);
            }
            KeyCode::Down => {
                self.scroll = (self.scroll + 1).min(max_scroll);
            }
            KeyCode::PageUp => {
                self.scroll = self.scroll.saturating_sub(page);
            }
            KeyCode::PageDown => {
                self.scroll = (self.scroll + page).min(max_scroll);
            }
            KeyCode::Char(c)
                if !key.modifiers.contains(KeyModifiers::CONTROL)
                    && !key.modifiers.contains(KeyModifiers::ALT) =>
            {
                self.filter.push(c);
                self.scroll = 0;
            }
            _ => {}
        }
    }

    fn page_step(&self) -> usize {
        self.last_view_height.saturating_sub(2).max(5)
    }

    fn max_scroll(&self) -> usize {
        let total = build_rows(&self.filter).len();
        let visible = self.last_view_height.max(1);
        total.saturating_sub(visible)
    }
}

/// Normalise une chaîne pour la recherche (minuscules + repli des accents français courants).
pub fn normalize_search(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars().flat_map(char::to_lowercase) {
        match ch {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => out.push('a'),
            'ç' => out.push('c'),
            'è' | 'é' | 'ê' | 'ë' => out.push('e'),
            'ì' | 'í' | 'î' | 'ï' => out.push('i'),
            'ñ' => out.push('n'),
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' => out.push('o'),
            'ù' | 'ú' | 'û' | 'ü' => out.push('u'),
            'ý' | 'ÿ' => out.push('y'),
            'œ' => out.push_str("oe"),
            'æ' => out.push_str("ae"),
            other => out.push(other),
        }
    }
    out
}

/// Indique si un raccourci correspond au texte de recherche (tous les mots doivent correspondre).
pub fn shortcut_matches(shortcut: &Shortcut, filter: &str) -> bool {
    let norm_filter = normalize_search(filter);
    let terms: Vec<&str> = norm_filter.split_whitespace().collect();
    if terms.is_empty() {
        return true;
    }
    let haystack = format!(
        "{} {} {}",
        normalize_search(shortcut.group.title()),
        normalize_search(shortcut.keys),
        normalize_search(shortcut.description)
    );
    terms.iter().all(|term| haystack.contains(term))
}

/// Construit la liste des lignes groupées (en-têtes + raccourcis + séparateurs) selon le filtre.
pub fn build_rows(filter: &str) -> Vec<HelpRow> {
    let mut rows = Vec::new();
    for &group in HelpGroup::ALL {
        let matched: Vec<&'static Shortcut> =
            all_shortcuts().filter(|s| s.group == group && shortcut_matches(s, filter)).collect();
        if matched.is_empty() {
            continue;
        }
        if !rows.is_empty() {
            rows.push(HelpRow::Spacer);
        }
        rows.push(HelpRow::Header { group, count: matched.len() });
        for s in matched {
            rows.push(HelpRow::Entry(s));
        }
    }
    rows
}

/// Renvoie l'indice de ligne de l'en-tête du groupe demandé (ou 0 s'il est absent).
pub fn group_offset(rows: &[HelpRow], group: HelpGroup) -> usize {
    rows.iter()
        .position(|r| matches!(r, HelpRow::Header { group: g, .. } if *g == group))
        .unwrap_or(0)
}

/// Nombre total de raccourcis présents dans `rows`.
pub fn entry_count(rows: &[HelpRow]) -> usize {
    rows.iter().filter(|r| matches!(r, HelpRow::Entry(_))).count()
}

// ---------- Affichage ----------

/// Dessine le panneau d'aide plein écran dans `area`.
pub fn draw(f: &mut Frame, help: &mut HelpPanel, area: Rect) {
    if area.width < 10 || area.height < 5 {
        return;
    }
    crate::mouse::popup(f, area);

    let rows = build_rows(&help.filter);
    let matched_entries = entry_count(&rows);
    let total_entries = all_shortcuts().count();

    let title = if help.filter.trim().is_empty() {
        format!(" Aide · Raccourcis clavier ({total_entries}) ")
    } else {
        format!(" Aide · Raccourcis clavier ({matched_entries}/{total_entries}) ")
    };

    let footer = if help.filtering {
        " Saisir pour filtrer · Entrée : valider · Ctrl+U : vider · Échap : annuler · F1 : fermer "
    } else {
        " ↑↓/jk · PageUp/PageDown · Home/End : défiler · / : filtrer · Échap / F1 : fermer "
    };

    let outer = Block::bordered()
        .border_type(BorderType::Thick)
        .border_style(Style::default().fg(Color::Cyan))
        .title(title)
        .title_bottom(Line::from(footer).style(Style::default().fg(Color::Gray)));
    let inner = outer.inner(area);
    f.render_widget(outer, area);

    if inner.height < 2 || inner.width < 8 {
        return;
    }

    let [search_area, list_area] =
        Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(inner);

    // Barre de recherche en haut du panneau.
    let search_line = if help.filtering {
        Line::from(vec![
            Span::styled(
                "Recherche (/) : ",
                Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD),
            ),
            Span::raw(format!("{}▏", help.filter)),
        ])
    } else if !help.filter.is_empty() {
        Line::from(vec![
            Span::styled(
                "Filtre (/) : ",
                Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
            ),
            Span::raw(help.filter.as_str()),
            Span::styled("  (/ pour modifier)", Style::default().fg(Color::DarkGray)),
        ])
    } else {
        Line::from(vec![
            Span::styled("Recherche : ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                "appuie sur / pour filtrer par touche, action ou contexte",
                Style::default().fg(Color::DarkGray).italic(),
            ),
        ])
    };
    f.render_widget(Paragraph::new(search_line), search_area);

    let view_height = list_area.height as usize;
    help.last_view_height = view_height;

    if rows.is_empty() {
        f.render_widget(
            Paragraph::new("Aucun raccourci ne correspond à la recherche.")
                .style(Style::default().fg(Color::DarkGray)),
            list_area,
        );
        return;
    }

    let max_scroll = rows.len().saturating_sub(view_height);
    if help.scroll > max_scroll {
        help.scroll = max_scroll;
    }

    // Largeur de la colonne des touches, adaptée à la taille du terminal.
    let key_col_width = (list_area.width as usize / 3).clamp(18, 30);

    let visible_lines: Vec<Line<'static>> = rows
        .iter()
        .skip(help.scroll)
        .take(view_height)
        .map(|row| render_row(row, help.active_group, key_col_width))
        .collect();

    f.render_widget(Paragraph::new(visible_lines), list_area);

    // Indicateur discret de défilement dans le coin haut droit de la bordure.
    if rows.len() > view_height {
        let first = help.scroll + 1;
        let last = (help.scroll + view_height).min(rows.len());
        let pos_label = format!(" {first}-{last}/{} ", rows.len());
        let label_len = pos_label.chars().count() as u16;
        if area.width > label_len + 4 {
            let pos_rect = Rect::new(area.x + area.width - label_len - 2, area.y, label_len, 1);
            f.render_widget(
                Paragraph::new(pos_label).style(Style::default().fg(Color::Gray)),
                pos_rect,
            );
        }
    }
}

fn render_row(
    row: &HelpRow,
    active_group: Option<HelpGroup>,
    key_col_width: usize,
) -> Line<'static> {
    match row {
        HelpRow::Spacer => Line::raw(""),
        HelpRow::Header { group, count } => {
            let is_active = active_group == Some(*group);
            let mut spans = vec![
                Span::styled("── ", Style::default().fg(Color::DarkGray)),
                Span::styled(
                    group.title(),
                    Style::default()
                        .fg(if is_active { Color::Cyan } else { Color::Yellow })
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!(" ({count}) "), Style::default().fg(Color::DarkGray)),
            ];
            if is_active {
                spans.push(Span::styled(
                    "• contexte actif",
                    Style::default().fg(Color::Green).add_modifier(Modifier::BOLD),
                ));
            }
            Line::from(spans)
        }
        HelpRow::Entry(shortcut) => {
            let key_len = shortcut.keys.chars().count();
            let pad = key_col_width.saturating_sub(key_len).max(2);
            Line::from(vec![
                Span::raw("  "),
                Span::styled(
                    shortcut.keys,
                    Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
                ),
                Span::raw(" ".repeat(pad)),
                Span::raw(shortcut.description),
            ])
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn context_maps_focus_and_view_to_group() {
        assert_eq!(HelpGroup::from_context(Focus::Tree, View::Query), HelpGroup::Tree);
        assert_eq!(HelpGroup::from_context(Focus::Editor, View::Query), HelpGroup::Editor);
        assert_eq!(HelpGroup::from_context(Focus::Results, View::Query), HelpGroup::Results);
        assert_eq!(HelpGroup::from_context(Focus::Results, View::Dashboard), HelpGroup::Dashboard);
        assert_eq!(HelpGroup::from_context(Focus::Tree, View::Dashboard), HelpGroup::Tree);
    }

    #[test]
    fn open_for_positions_scroll_on_matching_group() {
        let mut panel = HelpPanel::default();
        panel.open_for(HelpGroup::Results);
        assert!(panel.open);
        assert_eq!(panel.active_group, Some(HelpGroup::Results));
        let rows = build_rows("");
        assert_eq!(
            rows.get(panel.scroll),
            Some(&HelpRow::Header {
                group: HelpGroup::Results,
                count: SHORTCUTS.iter().filter(|s| s.group == HelpGroup::Results).count(),
            })
        );
    }

    #[test]
    fn filtering_is_case_and_accent_insensitive_with_multi_terms() {
        let rows = build_rows("echap");
        assert!(entry_count(&rows) >= 2);
        assert!(rows.iter().any(|r| matches!(r, HelpRow::Entry(s) if s.keys.contains("Échap"))));

        let rows_editor = build_rows("editeur autocompletion");
        assert!(entry_count(&rows_editor) >= 1);
        assert!(rows_editor.iter().all(|r| match r {
            HelpRow::Header { group, .. } =>
                *group == HelpGroup::Editor
                    || *group == HelpGroup::Global
                    || *group == HelpGroup::Tree,
            HelpRow::Entry(s) => shortcut_matches(s, "editeur autocompletion"),
            HelpRow::Spacer => true,
        }));

        let empty = build_rows("zzzz_introuvable_xyz");
        assert!(empty.is_empty());
    }

    #[test]
    fn keys_handle_filtering_scrolling_and_closing() {
        let mut panel = HelpPanel { last_view_height: 10, ..Default::default() };
        panel.open_for(HelpGroup::Global);
        assert_eq!(panel.scroll, 0);

        panel.on_key(key(KeyCode::Down));
        assert_eq!(panel.scroll, 1);
        panel.on_key(key(KeyCode::PageDown));
        assert!(panel.scroll > 1);
        panel.on_key(key(KeyCode::Home));
        assert_eq!(panel.scroll, 0);

        // Activation du filtre via `/`.
        panel.on_key(key(KeyCode::Char('/')));
        assert!(panel.filtering);
        panel.on_key(key(KeyCode::Char('j')));
        panel.on_key(key(KeyCode::Char('s')));
        panel.on_key(key(KeyCode::Char('o')));
        panel.on_key(key(KeyCode::Char('n')));
        assert_eq!(panel.filter, "json");

        // Entrée valide le filtre et sort du mode saisie.
        panel.on_key(key(KeyCode::Enter));
        assert!(!panel.filtering);
        assert_eq!(panel.filter, "json");

        // Échap ferme le panneau hors mode saisie.
        panel.on_key(key(KeyCode::Esc));
        assert!(!panel.open);

        // F1 ferme même en mode saisie de filtre.
        panel.open_for(HelpGroup::Tree);
        panel.on_key(key(KeyCode::Char('/')));
        assert!(panel.filtering);
        panel.on_key(key(KeyCode::F(1)));
        assert!(!panel.open);
    }

    #[test]
    fn esc_during_filter_cancels_filter_without_closing_panel() {
        let mut panel = HelpPanel::default();
        panel.open_for(HelpGroup::Editor);
        let initial_scroll = panel.scroll;
        panel.on_key(key(KeyCode::Char('/')));
        panel.on_key(key(KeyCode::Char('x')));
        assert_eq!(panel.filter, "x");

        panel.on_key(key(KeyCode::Esc));
        assert!(panel.open);
        assert!(!panel.filtering);
        assert!(panel.filter.is_empty());
        assert_eq!(panel.scroll, initial_scroll);
    }

    #[test]
    fn all_groups_have_at_least_one_shortcut() {
        for &group in HelpGroup::ALL.iter().filter(|g| **g != HelpGroup::Custom) {
            assert!(
                SHORTCUTS.iter().any(|s| s.group == group),
                "le groupe {:?} ne contient aucun raccourci",
                group
            );
        }
    }

    /// Extrait tous les segments entre backticks (`...`) d'une chaîne.
    fn extract_backticks(s: &str) -> Vec<&str> {
        let mut out = Vec::new();
        let mut rest = s;
        while let Some(start) = rest.find('`') {
            let after = &rest[start + 1..];
            let Some(end) = after.find('`') else { break };
            let token = after[..end].trim();
            if !token.is_empty() {
                out.push(token);
            }
            rest = &after[end + 1..];
        }
        out
    }

    #[test]
    fn readme_shortcuts_table_is_covered_by_help() {
        const README: &str = include_str!("../README.md");
        let mut in_table = false;
        let mut checked = 0usize;

        for line in README.lines() {
            let trimmed = line.trim();
            if trimmed == "## Touches" {
                in_table = true;
                continue;
            }
            if in_table && trimmed.starts_with("## ") {
                break;
            }
            if !in_table || !trimmed.starts_with('|') {
                continue;
            }
            let cells: Vec<&str> = trimmed.split('|').collect();
            if cells.len() < 3 {
                continue;
            }
            let col1 = cells[1].trim();
            let col2 = cells[2].trim();
            if col1 == "Touche" || col1.starts_with("---") {
                continue;
            }

            let tokens = extract_backticks(col1);
            // Si la 1re colonne contient des raccourcis (`F1`, `Ctrl+T`…), chacun doit
            // apparaître dans `SHORTCUTS`. Sinon (ex. « Modale mot de passe »), on vérifie
            // qu'un libellé de cette modale figure dans l'aide.
            if !tokens.is_empty() {
                for token in tokens {
                    // Ignore les plages numériques ou chemins qui ne sont pas un libellé isolé.
                    let found = SHORTCUTS
                        .iter()
                        .any(|s| s.keys.contains(token) || s.description.contains(token));
                    assert!(
                        found,
                        "Le raccourci « {token} » documenté dans README.md (ligne: {trimmed}) est absent de help::SHORTCUTS"
                    );
                    checked += 1;
                }
            } else {
                // Ex. « Modale mot de passe » : vérifie les touches documentées en col2.
                for token in extract_backticks(col2) {
                    let found = SHORTCUTS
                        .iter()
                        .any(|s| s.keys.contains(token) || s.description.contains(token));
                    assert!(
                        found,
                        "Le raccourci « {token} » de la ligne « {col1} » dans README.md est absent de help::SHORTCUTS"
                    );
                    checked += 1;
                }
            }
        }
        assert!(
            checked >= 40,
            "Trop peu de raccourcis vérifiés depuis README.md ({checked}) — format de table modifié ?"
        );
    }

    #[test]
    fn app_f1_opens_contextual_help_and_ignores_modals() {
        use crate::app::App;
        use crate::config::Config;
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app = App::new(Config { servers: vec![] }).unwrap();
        assert_eq!(app.focus, Focus::Tree);

        // F1 depuis l'arbre → groupe Arbre.
        app.on_key(key(KeyCode::F(1)));
        assert!(app.help.open);
        assert_eq!(app.help.active_group, Some(HelpGroup::Tree));

        // Rendu plein écran via TestBackend.
        let backend = TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
        let rendered: String =
            terminal.backend().buffer().content().iter().map(|c| c.symbol()).collect();
        assert!(rendered.contains("Aide · Raccourcis clavier"));
        assert!(rendered.contains("Arbre (Navigateur)"));
        assert!(rendered.contains("contexte actif"));

        // F1 referme l'aide.
        app.on_key(key(KeyCode::F(1)));
        assert!(!app.help.open);

        // F1 depuis l'éditeur → groupe Éditeur SQL.
        app.focus = Focus::Editor;
        app.on_key(key(KeyCode::F(1)));
        assert!(app.help.open);
        assert_eq!(app.help.active_group, Some(HelpGroup::Editor));
        app.on_key(key(KeyCode::Esc));
        assert!(!app.help.open);

        // F1 depuis les résultats (mode Requête) → groupe Résultats.
        app.focus = Focus::Results;
        app.view = View::Query;
        app.on_key(key(KeyCode::F(1)));
        assert_eq!(app.help.active_group, Some(HelpGroup::Results));
        app.on_key(key(KeyCode::Esc));

        // F1 depuis les résultats (mode Tableau de bord) → groupe Tableau de bord.
        app.view = View::Dashboard;
        app.on_key(key(KeyCode::F(1)));
        assert_eq!(app.help.active_group, Some(HelpGroup::Dashboard));
        app.on_key(key(KeyCode::Esc));

        // F1 ne s'ouvre pas lorsqu'une modale (ex. historique F3) est ouverte.
        app.on_key(key(KeyCode::F(3)));
        assert!(app.history.open);
        app.on_key(key(KeyCode::F(1)));
        assert!(!app.help.open);
        app.on_key(key(KeyCode::Esc));
        assert!(!app.history.open);
    }
}
