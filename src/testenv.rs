//! Réglages des tests d'intégration (serveur PostgreSQL Docker).
//!
//! `PGTUI_TEST_PORT` choisit le serveur (défaut 55432) : la matrice
//! `scripts/pg-matrix.sh` démarre PG 12 à 18 sur les ports 15412 à 15418.

/// Port du serveur de test.
pub fn port() -> u16 {
    std::env::var("PGTUI_TEST_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(55432)
}

/// Version majeure attendue (déduite du port de la matrice), pour les tests qui en dépendent.
#[allow(dead_code)]
pub fn major() -> Option<u32> {
    let p = port();
    (15412..=15418).contains(&p).then(|| u32::from(p - 15400))
}

/// Conteneur Docker du serveur de test (`PGTUI_DOCKER_CONTAINER`, défaut `pgtui-test`).
pub fn container() -> String {
    std::env::var("PGTUI_DOCKER_CONTAINER").unwrap_or_else(|_| "pgtui-test".into())
}
