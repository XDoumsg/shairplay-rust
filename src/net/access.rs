// AirPlay Lite, 2026-12-23. Additional application consent; all protocol
// validation remains with the library's normal request handler.
//! Application policy for an explicitly bound, externally advertised receiver.
use std::{future::Future, net::SocketAddr, pin::Pin, sync::Arc};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// Anonymous control events. No request text or client identifiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// Accepted TCP connection.
    Connected,
    /// Address outside the selected network.
    OutsideScope,
    /// Receiver information.
    Info,
    /// PIN requested.
    Pin,
    /// Pairing request.
    Pairing,
    /// Legacy PIN setup, distinct from the regular pairing route.
    PinSetup,
    /// Verification request.
    Verify,
    /// Endpoint authentication.
    Endpoint,
    /// Media setup.
    Setup,
    /// Record request.
    Record,
}

impl Stage {
    fn classify(method: &str, path: &str) -> Option<Self> {
        match (method, path.split('?').next()?) {
            ("GET", "/info") => Some(Self::Info),
            ("POST", "/pair-pin-start") => Some(Self::Pin),
            ("POST", "/pair-setup") => Some(Self::Pairing),
            ("POST", "/pair-setup-pin") => Some(Self::PinSetup),
            ("POST", "/pair-verify") => Some(Self::Verify),
            ("POST", "/fp-setup") => Some(Self::Endpoint),
            ("SETUP", _) => Some(Self::Setup),
            ("RECORD", _) => Some(Self::Record),
            _ => None,
        }
    }
}

/// Additional restrictions on top of the library's protocol authentication.
pub trait Policy: Send + Sync {
    /// Check both socket endpoints before constructing the connection handler.
    fn accepts(&self, local: SocketAddr, peer: SocketAddr) -> bool;
    /// Authorize the first media request of a single control connection.
    fn approve(&self, peer: SocketAddr) -> Pin<Box<dyn Future<Output = bool> + Send + '_>>;
    /// Include the accepted socket's local endpoint when networks overlap.
    /// Single-interface policies can keep using their existing approval path.
    fn approve_on(
        &self,
        _local: SocketAddr,
        peer: SocketAddr,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + '_>> {
        self.approve(peer)
    }
    /// Report a fixed stage and the reply code only.
    fn progress(&self, stage: Stage, status: Option<u16>);
    /// The owner has gone away. Revoke all previously issued output handles.
    fn retired(&self);
}

/// Chosen once by the receiver before binding, never by a remote request.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Profile {
    Protected,
    #[cfg(feature = "video")]
    TransientMirror,
}

pub(crate) struct Controller {
    pub(crate) profile: Profile,
    #[cfg(feature = "video")]
    records: std::sync::OnceLock<(Vec<u8>, Vec<u8>)>,
    policy: Arc<dyn Policy>,
    slot: Arc<Semaphore>,
}

impl Controller {
    #[cfg(feature = "video")]
    pub(crate) fn cache_records(&self, info: &crate::AirPlayServiceInfo) {
        if let Ok(records) = info.txt_records() {
            let _ = self.records.set(records);
        }
    }

    #[cfg(feature = "video")]
    pub(crate) fn add_txt(&self, url: &str, fields: &mut plist::Dictionary) {
        let Some((_, query)) = url.split_once('?') else {
            return;
        };
        let Some((screen, audio)) = self.records.get() else {
            return;
        };
        for (key, record) in [("txtAirPlay", screen), ("txtRAOP", audio)] {
            if query.split('&').any(|part| part == key) {
                fields.insert(key.to_owned(), plist::Value::Data(record.clone()));
            }
        }
    }

    pub(crate) fn new(policy: Arc<dyn Policy>, profile: Profile) -> Self {
        Self {
            profile,
            policy,
            #[cfg(feature = "video")]
            records: std::sync::OnceLock::new(),
            slot: Arc::new(Semaphore::new(1)),
        }
    }

    pub(crate) fn open(&self, local: SocketAddr, peer: SocketAddr) -> Option<Session> {
        if !self.policy.accepts(local, peer) {
            self.policy.progress(Stage::OutsideScope, None);
            return None;
        }
        self.policy.progress(Stage::Connected, None);
        Some(Session {
            profile: self.profile,
            #[cfg(feature = "video")]
            endpoint_ready: false,
            policy: self.policy.clone(),
            slot: self.slot.clone(),
            permit: None,
            local,
            peer,
        })
    }
}

pub(crate) struct Session {
    profile: Profile,
    #[cfg(feature = "video")]
    endpoint_ready: bool,
    policy: Arc<dyn Policy>,
    slot: Arc<Semaphore>,
    permit: Option<OwnedSemaphorePermit>,
    local: SocketAddr,
    peer: SocketAddr,
}

impl Session {
    pub(crate) fn report(&mut self, method: &str, path: &str, status: u16) {
        if let Some(stage) = Stage::classify(method, path) {
            // Require the upstream endpoint negotiation on this very connection.
            // A successful reply alone never authorizes a stream.
            #[cfg(feature = "video")]
            if stage == Stage::Endpoint {
                self.endpoint_ready = status == 200;
            }
            self.policy.progress(stage, Some(status));
        }
    }

    pub(crate) async fn allow(
        &mut self,
        method: &str,
        path: &str,
        protected: bool,
    ) -> Result<(), u16> {
        if matches!(
            Stage::classify(method, path),
            Some(Stage::Pin | Stage::PinSetup | Stage::Pairing | Stage::Verify)
        ) {
            return (self.slot.available_permits() > 0).then_some(()).ok_or(409);
        }
        if !matches!(
            method,
            "SETUP" | "ANNOUNCE" | "SET_PARAMETER" | "RECORD" | "FLUSH" | "TEARDOWN"
        ) {
            return Ok(());
        }
        match self.profile {
            Profile::Protected => {
                if !self.local.ip().is_loopback() && !protected {
                    return Err(403);
                }
            }
            #[cfg(feature = "video")]
            Profile::TransientMirror => {
                // The upstream transient video profile has its own negotiation.
                // It never inherits a PIN grant or accepts classic ANNOUNCE.
                if method == "ANNOUNCE" || !self.endpoint_ready {
                    return Err(403);
                }
            }
        }
        if self.permit.is_some() {
            return Ok(());
        }
        if !matches!(method, "SETUP" | "ANNOUNCE") {
            return Err(454);
        }
        let permit = self.slot.clone().try_acquire_owned().map_err(|_| 409u16)?;
        if !self.policy.accepts(self.local, self.peer)
            || !self.policy.approve_on(self.local, self.peer).await
            || !self.policy.accepts(self.local, self.peer)
        {
            return Err(403);
        }
        self.permit = Some(permit);
        Ok(())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if self.permit.is_some() {
            self.policy.retired();
        }
    }
}

#[cfg(all(feature = "video", test))]
mod tests;
