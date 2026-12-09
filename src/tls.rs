//! Connexion chiffrée (TLS) avec rustls, sur le modèle de `sslmode` de libpq.
//!
//! | `sslmode`     | Chiffré      | Certificat vérifié         |
//! |---------------|--------------|----------------------------|
//! | `disable`     | non          | –                          |
//! | `prefer`      | si possible  | non                        |
//! | `require`     | oui          | non                        |
//! | `verify-ca`   | oui          | signé par une CA connue    |
//! | `verify-full` | oui          | CA + nom du serveur        |

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, anyhow};
use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{WebPkiSupportedAlgorithms, verify_tls12_signature, verify_tls13_signature};
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, Error, RootCertStore, SignatureScheme,
};
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use serde::Deserialize;
use tokio_postgres_rustls::MakeRustlsConnect;

use crate::config::Server;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SslMode {
    Disable,
    /// Valeur par défaut, comme libpq.
    #[default]
    Prefer,
    Require,
    VerifyCa,
    VerifyFull,
}

impl SslMode {
    /// Mode transmis à tokio-postgres (la vérification est faite par rustls).
    pub fn postgres(self) -> tokio_postgres::config::SslMode {
        use tokio_postgres::config::SslMode as M;
        match self {
            SslMode::Disable => M::Disable,
            SslMode::Prefer => M::Prefer,
            SslMode::Require | SslMode::VerifyCa | SslMode::VerifyFull => M::Require,
        }
    }

    /// Nom libpq du mode TLS (pour la variable d'environnement `PGSSLMODE`).
    pub fn as_libpq_str(self) -> &'static str {
        match self {
            SslMode::Disable => "disable",
            SslMode::Prefer => "prefer",
            SslMode::Require => "require",
            SslMode::VerifyCa => "verify-ca",
            SslMode::VerifyFull => "verify-full",
        }
    }
}

/// Connecteur TLS pour un serveur de la config.
pub fn connector(server: &Server) -> Result<MakeRustlsConnect> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let builder = ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()?;

    let builder = match server.sslmode {
        SslMode::Disable | SslMode::Prefer | SslMode::Require => {
            builder.dangerous().with_custom_certificate_verifier(Arc::new(NoVerify(
                provider.signature_verification_algorithms,
            )))
        }
        SslMode::VerifyCa | SslMode::VerifyFull => {
            let roots = Arc::new(root_store(server)?);
            let webpki = WebPkiServerVerifier::builder_with_provider(roots, provider.clone())
                .build()
                .context("vérificateur de certificats")?;
            if server.sslmode == SslMode::VerifyCa {
                builder.dangerous().with_custom_certificate_verifier(Arc::new(IgnoreName(webpki)))
            } else {
                builder.with_webpki_verifier(webpki)
            }
        }
    };

    let config = match client_cert(server)? {
        Some((certs, key)) => {
            builder.with_client_auth_cert(certs, key).context("certificat client")?
        }
        None => builder.with_no_client_auth(),
    };
    Ok(MakeRustlsConnect::new(config))
}

/// Fichier de `~/.postgresql/` (emplacements par défaut de libpq).
fn libpq_default(name: &str) -> Option<PathBuf> {
    let p = dirs::home_dir()?.join(".postgresql").join(name);
    p.exists().then_some(p)
}

/// Remplace un `~` initial par le dossier personnel.
pub fn expand(path: &Path) -> PathBuf {
    match (path.strip_prefix("~"), dirs::home_dir()) {
        (Ok(rest), Some(home)) => home.join(rest),
        _ => path.to_path_buf(),
    }
}

/// CA de confiance : `sslrootcert`, sinon `~/.postgresql/root.crt`, sinon celles du système.
fn root_store(server: &Server) -> Result<RootCertStore> {
    let mut roots = RootCertStore::empty();
    let file = server.sslrootcert.as_deref().map(expand).or_else(|| libpq_default("root.crt"));
    match file {
        Some(path) => {
            for cert in CertificateDer::pem_file_iter(&path)
                .with_context(|| format!("lecture de {}", path.display()))?
            {
                roots.add(
                    cert.with_context(|| format!("certificat invalide dans {}", path.display()))?,
                )?;
            }
        }
        None => {
            let found = rustls_native_certs::load_native_certs();
            roots.add_parsable_certificates(found.certs);
        }
    }
    if roots.is_empty() {
        return Err(anyhow!(
            "aucune autorité de certification (CA) trouvée : renseigne sslrootcert"
        ));
    }
    Ok(roots)
}

/// Certificat client : `sslcert` + `sslkey`, sinon ceux de `~/.postgresql/` s'ils existent.
fn client_cert(
    server: &Server,
) -> Result<Option<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>)>> {
    let (cert, key) = match (&server.sslcert, &server.sslkey) {
        (Some(c), Some(k)) => (expand(c), expand(k)),
        (None, None) => match (libpq_default("postgresql.crt"), libpq_default("postgresql.key")) {
            (Some(c), Some(k)) => (c, k),
            _ => return Ok(None),
        },
        _ => return Err(anyhow!("sslcert et sslkey vont ensemble : renseigne les deux")),
    };
    let certs = CertificateDer::pem_file_iter(&cert)
        .and_then(|it| it.collect::<Result<Vec<_>, _>>())
        .with_context(|| format!("lecture de {}", cert.display()))?;
    let key = PrivateKeyDer::from_pem_file(&key)
        .with_context(|| format!("lecture de {}", key.display()))?;
    Ok(Some((certs, key)))
}

/// `prefer` / `require` : chiffre sans vérifier le certificat (comme libpq).
/// Les signatures de la négociation restent vérifiées.
#[derive(Debug)]
struct NoVerify(WebPkiSupportedAlgorithms);

impl ServerCertVerifier for NoVerify {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls12_signature(message, cert, dss, &self.0)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(message, cert, dss, &self.0)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.supported_schemes()
    }
}

/// `verify-ca` : vérification complète, sauf le nom du serveur.
#[derive(Debug)]
struct IgnoreName(Arc<WebPkiServerVerifier>);

impl ServerCertVerifier for IgnoreName {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        match self.0.verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
        {
            Err(Error::InvalidCertificate(
                CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. },
            )) => Ok(ServerCertVerified::assertion()),
            other => other,
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.0.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.0.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.supported_verify_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Deserialize)]
    struct T {
        sslmode: SslMode,
    }

    #[test]
    fn sslmode_libpq_names() {
        let parse = |v: &str| toml::from_str::<T>(&format!("sslmode = \"{v}\"")).map(|t| t.sslmode);
        assert_eq!(parse("verify-full").unwrap(), SslMode::VerifyFull);
        assert_eq!(parse("verify-ca").unwrap(), SslMode::VerifyCa);
        assert_eq!(parse("disable").unwrap(), SslMode::Disable);
        assert!(parse("allow-everything").is_err());
        assert_eq!(SslMode::default(), SslMode::Prefer);
    }

    #[test]
    fn expand_tilde() {
        let home = dirs::home_dir().unwrap();
        assert_eq!(expand(Path::new("~/.postgresql/root.crt")), home.join(".postgresql/root.crt"));
        assert_eq!(expand(Path::new("/etc/ca.crt")), PathBuf::from("/etc/ca.crt"));
    }
}
