//! A friend's join end to end, on loopback: the link the host writes, the link parser and the
//! connect the apps use, the invite server's real rules, and the host's real listener.

use super::*;
use crate::invites::knock_tests;
use crate::invites::tests::{displays, eventually, in_an_hour, FakeServer};
use crate::invites::{Grant, InviteState, Invites, LinkHost};
use pf_invite::seal::{Answer, Keys};
use punktfunk_core::client::{ConnectParams, Invite, NativeClient, PqPin, PqTrust};
use punktfunk_core::error::InviteError;
use punktfunk_core::reject::RejectReason;
use punktfunk_core::PunktfunkError;

const PORT: u16 = 19834;

/// A person's device: its certificate, and how often its app was told to wait for the operator.
struct Device {
    identity: (String, String),
    fingerprint: [u8; 32],
    waits: Arc<AtomicU32>,
}

impl Device {
    fn new() -> Self {
        let identity = endpoint::generate_identity_mldsa87().unwrap();
        Device {
            fingerprint: endpoint::fingerprint_of_pem(&identity.0).unwrap(),
            identity,
            waits: Arc::default(),
        }
    }

    /// Opens `link` in the background, with the token of an earlier join. `probe_only` is what
    /// `punktfunk join` connects with.
    fn open(
        &self,
        link: &str,
        rejoin: Option<[u8; 16]>,
        probe_only: bool,
    ) -> std::thread::JoinHandle<punktfunk_core::error::Result<NativeClient>> {
        let invite = pf_client_core::deeplink::parse(link).unwrap().invite;
        let invite = invite.expect("an invite link");
        let waits = self.waits.clone();
        let mode = punktfunk_core::Mode::exact(1280, 720, 60_000);
        let params = ConnectParams {
            pq: Some(PqTrust {
                identity: self.identity.clone(),
                host_pin: Some(PqPin::Pending(invite.pq)),
            }),
            invite: Some(Invite {
                server: invite.server,
                secret: invite.secret,
                rejoin,
            }),
            name: Some("Anna's Deck".into()),
            probe_only,
            on_pending: Some(Arc::new(move || {
                waits.fetch_add(1, Ordering::Relaxed);
            })),
            ..ConnectParams::new("", 0, mode, HANG)
        };
        std::thread::spawn(move || NativeClient::connect(params))
    }

    fn waits(&self) -> u32 {
        self.waits.load(Ordering::Relaxed)
    }
}

/// The one device that asks at the one invite: its knock's id and the code beside its name.
fn asking(invites: &Invites) -> Option<(String, String)> {
    let listed = invites.list();
    let mut asking = listed.iter().flat_map(|i| i.asking());
    let one = asking.next().map(|k| (k.id(), k.code()));
    assert!(asking.next().is_none(), "one device asks");
    one
}

#[test]
fn a_friend_joins_from_a_link_and_comes_back_until_the_invite_ends() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let rt = tokio::runtime::Runtime::new().unwrap();
    let soon = |what: &str, holds: &dyn Fn() -> bool| rt.block_on(eventually(what, holds));

    let server = FakeServer::start(true);
    let store = access_store_path("invite-join");
    let np = Arc::new(NativePairing::load_with(Some(store.clone()), None, false).unwrap());
    np.refuse_p256();
    let identity = crate::identity::ephemeral().unwrap();
    let host_pin = endpoint::fingerprint_of_pem(&identity.mldsa_cert_pem).unwrap();
    let addr = server.addr.to_string();
    let invites = Arc::new(Invites::open(
        store.with_file_name("invites.json"),
        move || addr.clone(),
        || None,
        LinkHost {
            pq: &hex::encode(host_pin),
            name: "Tom's PC",
        },
        np.clone(),
        displays(),
    ));
    // Two connects get as far as the host's listener.
    let (profiles, on) = (test_profiles(), Some(invites.clone()));
    let host = spawn_logged_host(PORT, 2, np.clone(), profiles, None, on, identity);
    let invite = invites.create(in_an_hour(), Grant::DEFAULT).unwrap();
    let link = invites.links(&invite).0;
    let registered = || invites.list()[0].state() == InviteState::Registered;
    soon("the invite is registered", &registered);

    // The operator sees the code the friend's screen shows, and until the approval the friend's
    // device has heard nothing but that it waits.
    let friend = Device::new();
    let join = friend.open(&link, None, true);
    soon("the friend asks", &|| asking(&invites).is_some());
    let (knock, code) = asking(&invites).unwrap();
    assert_eq!(code, punktfunk_core::fp::device_code(&friend.fingerprint));
    soon("the friend is told to wait", &|| friend.waits() == 1);
    let secret = pf_client_core::deeplink::parse(&link).unwrap().invite;
    let keys = Keys::new(&secret.unwrap().secret);
    let told = server.answers(&keys);
    assert!(!told.is_empty() && told.iter().all(|a| *a == Answer::Waiting));
    assert!(np.list().is_empty() && !join.is_finished());

    assert!(invites.approve(&invite.id, &knock));
    let client = join.join().unwrap().expect("the approved device gets in");
    assert_eq!(client.host_fingerprint, host_pin);
    let joined = client.joined.clone().expect("a join leaves a token");
    assert_eq!(joined.host_name, "Tom's PC");
    let [record] = &np.list()[..] else {
        panic!("one record")
    };
    assert_eq!(record.fingerprint, hex::encode(friend.fingerprint));
    assert_eq!(record.grants, Some(Grant::DEFAULT.grants));
    assert_eq!(record.expires_unix, Some(invite.expires_unix));
    assert_eq!(record.invite.as_deref(), Some(&*invite.id));
    drop(client);

    // The token spares the operator a second approval.
    let back = friend.open(&link, Some(joined.rejoin), false);
    let playing = back.join().unwrap().expect("the friend comes back");
    assert_eq!(friend.waits(), 1);
    assert!(asking(&invites).is_none() && np.list().len() == 1);
    assert!(playing.next_frame(HANG).is_ok());

    let stranger = Device::new();
    let join = stranger.open(&link, None, true);
    soon("the stranger asks", &|| asking(&invites).is_some());
    let (knock, _) = asking(&invites).unwrap();
    assert!(invites.deny(&invite.id, &knock).unwrap());
    let refused = join.join().unwrap().map(drop).unwrap_err();
    let declined = matches!(refused, PunktfunkError::Rejected(RejectReason::Denied, _));
    assert!(declined, "{refused:?}");

    // While the friend plays the host stays registered, and says itself that the invite ended.
    knock_tests::end(&invites, &np, &invite);
    let late = Device::new().open(&link, None, true).join().unwrap();
    let refused = late.map(drop).unwrap_err();
    let ended = matches!(refused, PunktfunkError::Invite(InviteError::Ended));
    assert!(ended, "{refused:?}");

    // Closed, the invite is unknown to the server, and the token opens nothing.
    assert!(invites.close(&invite.id).unwrap());
    let shut = friend.open(&link, Some(joined.rejoin), false).join();
    let refused = shut.unwrap().map(drop).unwrap_err();
    let gone = matches!(refused, PunktfunkError::Invite(InviteError::Gone));
    assert!(gone, "{refused:?}");
    assert!(playing.next_frame(HANG).is_ok(), "a session goes on");
    drop(playing);
    host.join().unwrap().unwrap();
}
