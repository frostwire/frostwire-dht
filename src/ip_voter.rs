//! Finding out our own external address from what remote nodes report.
//!
//! Every DHT response tells us the address its sender sees us at (BEP 42's
//! `ip` key). A node ID is only valid for that address, but one remote node
//! can be wrong or lying, and changing the ID rebuilds the routing table.
//! So the reports are votes, and an address needs several networks behind it.
//!
//! Provenance: the role of `src/ip_voter.cpp` (libtorrent RC_2_1), not its
//! rules, which adopt the first address anyone reports. `docs/PORTING.md`
//! lists the differences.
//!
//! [`IpVoter`] decides for one socket. [`ExternalAddressVoters`] keeps one
//! per socket and updates the [`Dht`]; the tokio driver uses it, and any
//! other owner of a [`Dht`] can.
//!
//! # Rules
//!
//! * Local, unspecified, multicast and broadcast addresses are ignored, and
//!   so is an address of another family than its reporter's.
//! * Each reporting network (IPv4 /24, IPv6 /64) has one vote per round, its
//!   first. A round lasts 10 minutes or 64 votes, or until it adopts an
//!   address.
//! * The first address needs 3 networks and two thirds of the votes.
//! * Another address replaces it with 5 networks and two thirds of the
//!   votes, at least 10 minutes after the last change.

use std::net::IpAddr;
use std::time::Duration;

use crate::events::Event;
use crate::net::is_local;
use crate::time::Time;
use crate::tracker::{Dht, SocketId};

/// How long votes are collected before they are thrown away, and the least
/// time between two changes of the address.
const ROUND: Duration = Duration::from_secs(600);

/// The most votes kept: a round ends when it has this many.
const MAX_VOTES: usize = 64;

/// Networks that must agree on the first address.
const FIRST_QUORUM: usize = 3;

/// Networks that must agree to replace an address.
const CHANGE_QUORUM: usize = 5;

/// Decides which external address the remote nodes agree on.
///
/// # Examples
///
/// ```
/// use frostwire_dht::ip_voter::IpVoter;
/// use frostwire_dht::time::Time;
///
/// let mut voter = IpVoter::new();
/// let us = "8.8.4.4".parse().unwrap();
/// let now = Time::ZERO;
/// assert_eq!(voter.cast_vote(us, "1.1.1.1".parse().unwrap(), now), None);
/// assert_eq!(voter.cast_vote(us, "1.1.1.2".parse().unwrap(), now), None); // same network
/// assert_eq!(voter.cast_vote(us, "2.2.2.2".parse().unwrap(), now), None);
/// assert_eq!(voter.cast_vote(us, "3.3.3.3".parse().unwrap(), now), Some(us));
/// assert_eq!(voter.external_address(), Some(us));
/// ```
#[derive(Debug, Clone, Default)]
pub struct IpVoter {
    /// The address in force and when it was adopted.
    adopted: Option<(IpAddr, Time)>,
    /// When the first vote of this round was cast.
    round_start: Time,
    /// This round's votes: the reporting network and the address it named.
    votes: Vec<(IpAddr, IpAddr)>,
}

impl IpVoter {
    /// A voter that knows no address yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The address adopted last, if any.
    #[must_use]
    pub fn external_address(&self) -> Option<IpAddr> {
        self.adopted.map(|(addr, _)| addr)
    }

    /// Counts the report of `source` that our address is `addr`. Returns the
    /// address when this vote made it the new external address.
    ///
    /// Only pass reports that answer a request of ours
    /// ([`Event::ExternalAddressVote`]): the source of any other datagram can
    /// be forged.
    pub fn cast_vote(&mut self, addr: IpAddr, source: IpAddr, now: Time) -> Option<IpAddr> {
        if !is_votable(addr) || addr.is_ipv4() != source.is_ipv4() {
            return None;
        }
        if self.votes.len() >= MAX_VOTES || now - self.round_start >= ROUND {
            self.votes.clear();
        }
        if self.votes.is_empty() {
            self.round_start = now;
        }
        let voter = network(source);
        if self.votes.iter().any(|(v, _)| *v == voter) {
            return None;
        }
        self.votes.push((voter, addr));

        let quorum = match self.adopted {
            None => FIRST_QUORUM,
            Some((current, _)) if current == addr => return None,
            Some((_, since)) if now - since < ROUND => return None,
            Some(_) => CHANGE_QUORUM,
        };
        let agree = self.votes.iter().filter(|(_, a)| *a == addr).count();
        if agree < quorum || agree * 3 < self.votes.len() * 2 {
            return None;
        }
        self.adopted = Some((addr, now));
        self.votes.clear();
        Some(addr)
    }
}

/// `true` for an address a node on the internet could see us at.
fn is_votable(addr: IpAddr) -> bool {
    let special = match addr {
        IpAddr::V4(a) => a.is_broadcast(),
        IpAddr::V6(a) => a.to_ipv4_mapped().is_some(),
    };
    !(special || addr.is_unspecified() || addr.is_multicast() || is_local(addr))
}

/// The network `addr` votes for: its /24 (IPv4) or /64 (IPv6), about what one
/// party gets to use freely.
fn network(addr: IpAddr) -> IpAddr {
    match addr {
        IpAddr::V4(a) => IpAddr::V4((u32::from(a) & !0xff).into()),
        IpAddr::V6(a) => IpAddr::V6((u128::from(a) >> 64 << 64).into()),
    }
}

/// One [`IpVoter`] per socket of a [`Dht`], which keeps its node IDs valid
/// for the external addresses (BEP 42).
///
/// Offer it every event of the [`Dht`]:
///
/// ```
/// use frostwire_dht::ip_voter::ExternalAddressVoters;
/// use frostwire_dht::settings::DhtSettings;
/// use frostwire_dht::time::Time;
/// use frostwire_dht::tracker::Dht;
///
/// let mut dht = Dht::builder(DhtSettings::default()).build();
/// let mut voters = ExternalAddressVoters::default();
/// for event in dht.drain_events() {
///     if voters.handle(&mut dht, &event, Time::ZERO) {
///         continue; // it was a vote
///     }
///     // handle the other events
/// }
/// ```
#[derive(Debug, Clone, Default)]
pub struct ExternalAddressVoters(Vec<(SocketId, IpVoter)>);

impl ExternalAddressVoters {
    /// Counts `event` if it is an [`Event::ExternalAddressVote`], and passes
    /// an address it decides to [`Dht::set_external_address`]. Returns
    /// whether the event was a vote.
    pub fn handle(&mut self, dht: &mut Dht, event: &Event, now: Time) -> bool {
        let Event::ExternalAddressVote {
            socket,
            addr,
            source,
        } = event
        else {
            return false;
        };
        let known = self.0.iter().position(|(s, _)| s == socket);
        let i = known.unwrap_or_else(|| {
            // forget the sockets removed since
            self.0
                .retain(|(s, _)| dht.sockets().any(|(id, _)| id == *s));
            self.0.push((*socket, IpVoter::new()));
            self.0.len() - 1
        });
        if let Some(external) = self.0[i].1.cast_vote(*addr, *source, now) {
            dht.set_external_address(*socket, external, now);
        }
        true
    }
}
