// AirPlay Lite, 2026-12-23. In-memory admission lifecycle only.
//! No listeners, protocol bodies, keys, identities or media.
use super::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};

#[derive(Default)]
struct Consent {
    grants: AtomicBool,
    departed: AtomicBool,
    prompted: AtomicUsize,
    retired: AtomicUsize,
}

impl Policy for Consent {
    fn accepts(&self, _: SocketAddr, _: SocketAddr) -> bool {
        !self.departed.load(SeqCst)
    }

    fn approve(&self, _: SocketAddr) -> Pin<Box<dyn Future<Output = bool> + Send + '_>> {
        Box::pin(async {
            self.prompted.fetch_add(1, SeqCst);
            tokio::task::yield_now().await;
            self.grants.load(SeqCst)
        })
    }

    fn progress(&self, _: Stage, _: Option<u16>) {}

    fn retired(&self) {
        self.retired.fetch_add(1, SeqCst);
    }
}

fn connection(controller: &Controller) -> Session {
    controller
        .open(
            ([192, 168, 1, 3], 5000).into(),
            ([192, 168, 1, 4], 51000).into(),
        )
        .unwrap()
}

#[tokio::test]
async fn consent_sees_the_actual_local_address_for_overlapping_networks() {
    struct Addressed(SocketAddr, SocketAddr);
    impl Policy for Addressed {
        fn accepts(&self, _: SocketAddr, _: SocketAddr) -> bool {
            true
        }
        fn approve(&self, _: SocketAddr) -> Pin<Box<dyn Future<Output = bool> + Send + '_>> {
            panic!("the peer alone cannot choose a network")
        }
        fn approve_on(
            &self,
            local: SocketAddr,
            peer: SocketAddr,
        ) -> Pin<Box<dyn Future<Output = bool> + Send + '_>> {
            Box::pin(std::future::ready(local == self.0 && peer == self.1))
        }
        fn progress(&self, _: Stage, _: Option<u16>) {}
        fn retired(&self) {}
    }
    let local = SocketAddr::from(([192, 168, 1, 3], 5000));
    let alternate = SocketAddr::from(([192, 168, 1, 5], 5000));
    let peer = SocketAddr::from(([192, 168, 1, 4], 51000));
    let controller = Controller::new(Arc::new(Addressed(local, peer)), Profile::TransientMirror);
    let mut first = controller.open(alternate, peer).unwrap();
    let mut second = controller.open(local, peer).unwrap();
    first.report("POST", "/fp-setup", 200);
    second.report("POST", "/fp-setup", 200);
    assert_eq!(first.allow("SETUP", "/", false).await, Err(403));
    assert_eq!(second.allow("SETUP", "/", false).await, Ok(()));
    assert_eq!(first.allow("SETUP", "/", false).await, Err(409));
}

#[tokio::test]
async fn pin_failure_does_not_enable_the_transient_policy() {
    let policy = Arc::new(Consent::default());
    let controller = Controller::new(policy.clone(), Profile::Protected);
    let mut c = connection(&controller);
    c.report("POST", "/pair-setup-pin", 404);
    c.report("POST", "/fp-setup", 200);
    assert_eq!(c.allow("SETUP", "/", false).await, Err(403));
    assert_eq!(policy.prompted.load(SeqCst), 0);
}

#[tokio::test]
async fn transient_needs_both_a_current_endpoint_and_explicit_consent() {
    let policy = Arc::new(Consent::default());
    let controller = Controller::new(policy.clone(), Profile::TransientMirror);
    let mut first = connection(&controller);
    let mut second = connection(&controller);
    first.report("POST", "/fp-setup", 400);
    assert_eq!(first.allow("SETUP", "/", false).await, Err(403));
    assert_eq!(policy.prompted.load(SeqCst), 0);
    first.report("POST", "/fp-setup", 200);
    assert_eq!(first.allow("ANNOUNCE", "/", false).await, Err(403));
    assert_eq!(first.allow("SETUP", "/", false).await, Err(403));
    assert_eq!(policy.prompted.load(SeqCst), 1);
    policy.grants.store(true, SeqCst);
    assert_eq!(second.allow("SETUP", "/", false).await, Err(403));
    assert_eq!(policy.prompted.load(SeqCst), 1);
    first.allow("SETUP", "/", false).await.unwrap();
    first.allow("RECORD", "/", false).await.unwrap();
    assert_eq!(policy.prompted.load(SeqCst), 2);
    second.report("POST", "/fp-setup", 200);
    assert_eq!(second.allow("SETUP", "/", false).await, Err(409));
    drop(first);
    assert_eq!(policy.retired.load(SeqCst), 1);
    policy.grants.store(false, SeqCst);
    assert_eq!(second.allow("SETUP", "/", false).await, Err(403));
    assert_eq!(policy.prompted.load(SeqCst), 3);
    drop(second);
    assert_eq!(policy.retired.load(SeqCst), 1);
}

#[tokio::test]
async fn withdrawal_while_prompting_prevents_installing_a_permit() {
    let policy = Arc::new(Consent::default());
    policy.grants.store(true, SeqCst);
    let controller = Controller::new(policy.clone(), Profile::TransientMirror);
    let mut c = connection(&controller);
    c.report("POST", "/fp-setup", 200);
    let (decision, ()) = tokio::join!(
        biased;
        c.allow("SETUP", "/", false),
        async { policy.departed.store(true, SeqCst); }
    );
    assert_eq!(decision, Err(403));
    assert!(c.permit.is_none());
    assert_eq!(policy.prompted.load(SeqCst), 1);
    assert_eq!(controller.slot.available_permits(), 1);
}
