//! Single-instance ownership and the second-launch route.
//!
//! Oracle: `apps/desktop/src/single-instance.ts`
//!
//! ```text
//! export function claimDesktopSingleInstance(application, focusOwner): boolean {
//!   if (!application.requestSingleInstanceLock()) {
//!     application.quit()
//!     return false
//!   }
//!   application.on('second-instance', focusOwner)
//!   return true
//! }
//! ```
//!
//! The function is called before any Desktop profile lifecycle begins
//! (`main.ts`: `const ownsDesktopInstance = claimDesktopSingleInstance(app, …)`),
//! so a second process obtains no profile access, registers no lifecycle work,
//! and quits. Tauri has no `requestSingleInstanceLock`, so the port acquires the
//! same role with a loopback owner socket: the first process binds
//! `127.0.0.1:<instance port>`, every later process fails to bind, forwards one
//! [`OPEN_URL`] wake-up to the owner, and reports [`InstanceOwnership::Secondary`]
//! — which the shell answers by quitting, exactly like the oracle's `false`.

use std::io::{self, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::thread;

use crate::deeplink::OPEN_URL;

/// Launch behaviour the shell offers an application singleton.
pub trait SingleInstanceApplication {
    /// Claim the process-lifetime lock; false when another process owns it.
    fn request_single_instance_lock(&mut self) -> bool;
    /// Quit this process without touching the Desktop profile.
    fn quit(&mut self);
    /// Register the focus/recreate callback for later launches.
    fn on_second_instance(&mut self, listener: Box<dyn Fn() + Send + Sync>);
}

/// Claim the process-lifetime Desktop lock and route later launches to the
/// owner, porting `claimDesktopSingleInstance`.
///
/// Returns true only in the process that may access the Desktop profile. The
/// secondary process quits and registers no lifecycle work.
pub fn claim_desktop_single_instance<A>(
    application: &mut A,
    focus_owner: impl Fn() + Send + Sync + 'static,
) -> bool
where
    A: SingleInstanceApplication,
{
    if !application.request_single_instance_lock() {
        application.quit();
        return false;
    }
    application.on_second_instance(Box::new(focus_owner));
    true
}

/// First port of the range the instance socket draws from.
///
/// The owner socket deliberately stays outside the Windows ephemeral range
/// (49152–65535). Inside it, any unrelated outbound connection can transiently
/// hold the hashed port; [`LoopbackInstance::acquire_at_with`] reads
/// `AddrInUse` as "another instance owns the shell", so the collision would be
/// misreported as a second launch and the process would quit with no window.
pub const INSTANCE_PORT_START: u16 = 28_100;

/// Last port of the range the instance socket draws from.
pub const INSTANCE_PORT_END: u16 = 28_999;

/// Port span the identifier hashes into.
const INSTANCE_PORT_SPAN: u16 = INSTANCE_PORT_END - INSTANCE_PORT_START + 1;

/// Whether this process owns the shell, or must forward and quit.
#[derive(Debug)]
pub enum InstanceOwnership {
    /// This process may run the shell and serve later launches.
    Primary(LoopbackInstance),
    /// Another process owns the shell; it was told to focus its window.
    Secondary,
}

/// The bound owner socket of the primary process.
#[derive(Debug)]
pub struct LoopbackInstance {
    listener: TcpListener,
    port: u16,
}

impl LoopbackInstance {
    /// Bind the owner socket for one application identifier.
    ///
    /// # Errors
    ///
    /// Returns the bind failure when the port cannot be bound for a reason
    /// other than another owner holding it.
    pub fn acquire(identifier: &str) -> io::Result<InstanceOwnership> {
        Self::acquire_at(instance_port(identifier))
    }

    /// Bind the owner socket at one explicit port (tests and fixed-port runs).
    ///
    /// # Errors
    ///
    /// Returns the bind failure when the port cannot be bound for a reason
    /// other than another owner holding it.
    pub fn acquire_at(port: u16) -> io::Result<InstanceOwnership> {
        Self::acquire_at_with(port, OPEN_URL)
    }

    /// Bind the owner socket at one port, waking a running owner with `link`.
    ///
    /// # Errors
    ///
    /// Returns the bind failure when the port cannot be bound for a reason
    /// other than another owner holding it.
    pub fn acquire_at_with(port: u16, link: &str) -> io::Result<InstanceOwnership> {
        match TcpListener::bind(("127.0.0.1", port)) {
            Ok(listener) => Ok(InstanceOwnership::Primary(Self { listener, port })),
            Err(error) if error.kind() == io::ErrorKind::AddrInUse => {
                // The owner is running: hand it the launch link and report a
                // secondary process. A refused wake-up still means the port is
                // owned, so the caller quits rather than duplicating the shell.
                let _ = notify_primary(port, link);
                Ok(InstanceOwnership::Secondary)
            }
            Err(error) => Err(error),
        }
    }

    /// The port later launches wake.
    #[must_use]
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Serve launch wake-ups on a background thread, passing every received
    /// link to `on_second_instance`.
    ///
    /// # Errors
    ///
    /// Returns the thread-spawn failure.
    pub fn handle_second_instances<F>(self, on_second_instance: F) -> io::Result<()>
    where
        F: Fn(&str) + Send + Sync + 'static,
    {
        let listener = self.listener;
        let on_second_instance = Arc::new(on_second_instance);
        thread::Builder::new()
            .name("dsh-desktop-instance".to_owned())
            .spawn(move || {
                for connection in listener.incoming() {
                    let Ok(connection) = connection else {
                        // A malformed launch cannot stop the owner from
                        // serving later ones.
                        continue;
                    };
                    // The link is the whole payload: one URL per line, exactly
                    // what the oracle's `second-instance`/`open-url` handlers
                    // receive.
                    let mut reader = io::BufReader::new(connection);
                    let mut link = String::new();
                    if io::BufRead::read_line(&mut reader, &mut link).is_err() {
                        continue;
                    }
                    on_second_instance(link.trim());
                }
            })
            .map(|_| ())
    }
}

/// Wake the owner of one instance port with one deep link.
///
/// # Errors
///
/// Returns the connection or write failure when no owner answers.
pub fn notify_primary(port: u16, link: &str) -> io::Result<()> {
    let mut stream = TcpStream::connect(("127.0.0.1", port))?;
    stream.write_all(format!("{link}\n").as_bytes())?;
    stream.flush()
}

/// The deterministic owner port of one application identifier.
///
/// The same identifier always resolves to the same owned-range port, so two
/// processes of one installation collide on the bind by design while unrelated
/// applications do not share an accidental lock.
#[must_use]
pub fn instance_port(identifier: &str) -> u16 {
    // FNV-1a: stable across processes and platforms, unlike a seeded hasher.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in identifier.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    INSTANCE_PORT_START + (hash % u64::from(INSTANCE_PORT_SPAN)) as u16
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::time::Duration;

    #[derive(Default)]
    struct FakeApplication {
        acquires: bool,
        quit_calls: usize,
        listeners: Vec<Box<dyn Fn() + Send + Sync>>,
    }

    impl SingleInstanceApplication for FakeApplication {
        fn request_single_instance_lock(&mut self) -> bool {
            self.acquires
        }

        fn quit(&mut self) {
            self.quit_calls += 1;
        }

        fn on_second_instance(&mut self, listener: Box<dyn Fn() + Send + Sync>) {
            self.listeners.push(listener);
        }
    }

    #[test]
    fn quits_a_second_process_without_registering_lifecycle_work() {
        let mut application = FakeApplication {
            acquires: false,
            ..FakeApplication::default()
        };
        let focused = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&focused);
        assert!(!claim_desktop_single_instance(
            &mut application,
            move || {
                counter.fetch_add(1, Ordering::SeqCst);
            }
        ));
        assert_eq!(application.quit_calls, 1);
        assert!(application.listeners.is_empty());
    }

    #[test]
    fn routes_a_later_launch_to_the_primary_process() {
        let mut application = FakeApplication {
            acquires: true,
            ..FakeApplication::default()
        };
        let focused = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&focused);
        assert!(claim_desktop_single_instance(&mut application, move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }));
        assert_eq!(application.quit_calls, 0);
        assert_eq!(application.listeners.len(), 1);
        application.listeners[0]();
        assert_eq!(focused.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn instance_port_is_stable_and_outside_the_ephemeral_range() {
        let first = instance_port("ai.deepseek.harness.rust");
        assert_eq!(first, instance_port("ai.deepseek.harness.rust"));
        assert_ne!(first, instance_port("ai.deepseek.harness.other"));
        for identifier in ["", "a", "ai.deepseek.harness.rust", "测试"] {
            let port = instance_port(identifier);
            assert!(
                (INSTANCE_PORT_START..=INSTANCE_PORT_END).contains(&port),
                "{port}"
            );
            // The Windows dynamic range must never own the lock: an unrelated
            // outbound connection there would look like another instance.
            assert!(
                !(49_152..=65_535).contains(&port),
                "{port} is in the Windows ephemeral range"
            );
        }
    }

    #[test]
    fn the_second_process_forwards_its_launch_to_the_owner() {
        let port = free_port();
        let ownership = LoopbackInstance::acquire_at(port).expect("bind owner");
        let InstanceOwnership::Primary(owner) = ownership else {
            panic!("first acquisition must own the instance");
        };
        let (sender, receiver) = mpsc::channel();
        owner
            .handle_second_instances(move |link| {
                sender.send(link.to_owned()).expect("focus receiver");
            })
            .expect("spawn owner thread");

        let second = LoopbackInstance::acquire_at(port).expect("second acquisition");
        assert!(matches!(second, InstanceOwnership::Secondary));
        let link = receiver
            .recv_timeout(Duration::from_secs(5))
            .expect("the owner is woken exactly like a second launch");
        assert_eq!(link, OPEN_URL);
        assert_eq!(
            crate::deeplink::route(&link),
            crate::deeplink::DeepLinkAction::FocusPrimary
        );
    }

    #[test]
    fn the_owner_routes_the_link_a_second_launch_carried() {
        let port = free_port();
        let InstanceOwnership::Primary(owner) =
            LoopbackInstance::acquire_at_with(port, "dsh://other").expect("bind owner")
        else {
            panic!("first acquisition must own the instance");
        };
        let (sender, receiver) = mpsc::channel();
        owner
            .handle_second_instances(move |link| {
                sender.send(link.to_owned()).expect("link receiver");
            })
            .expect("spawn owner thread");
        let second =
            LoopbackInstance::acquire_at_with(port, "dsh://other").expect("second acquisition");
        assert!(matches!(second, InstanceOwnership::Secondary));
        let link = receiver.recv_timeout(Duration::from_secs(5)).expect("link");
        assert_eq!(link, "dsh://other");
        assert_eq!(
            crate::deeplink::route(&link),
            crate::deeplink::DeepLinkAction::Ignore,
            "a link the shell does not route never focuses the window"
        );
    }

    #[test]
    fn notifying_an_unowned_port_fails() {
        let port = free_port();
        assert!(notify_primary(port, OPEN_URL).is_err());
    }

    /// One port nothing listens on: bind port 0, read it, release it.
    fn free_port() -> u16 {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("ephemeral bind");
        let port = listener.local_addr().expect("local addr").port();
        drop(listener);
        port
    }
}
