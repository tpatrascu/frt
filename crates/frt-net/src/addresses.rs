//! The own addresses: which others can use, and when they have changed.

use std::collections::HashSet;
use std::net::IpAddr;
use std::time::Duration;

use frt_sync::contact::{Address, MAX_ADDRESSES};
use netwatch::interfaces::{IpNet, State};
use tokio::time::Instant;

use crate::announce::is_virtual;
use crate::endpoint::{LinkLocal, Opened, is_link_local};

/// Others hear of new addresses only after they stayed the same for this long. Each change is a new
/// contact, which every device of every space gets.
pub const STABLE: Duration = Duration::from_secs(5);
/// At the beginning, nobody knows any address of this computer, and an invitation waits for them.
pub(crate) const FIRST: Duration = Duration::from_secs(1);

/// The addresses of all interfaces that lead to others. Without containers, virtual machines and
/// tunnels.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct OwnAddresses {
    /// Those that mean the same everywhere in a network. The best ones first.
    general: Vec<IpAddr>,
    /// First those of interfaces that have nothing else: only the first one can begin connections,
    /// see [`crate::endpoint::open`], and the devices at others have better addresses.
    pub(crate) link_local: Vec<LinkLocal>,
}

impl OwnAddresses {
    pub(crate) fn of(state: &State) -> Self {
        let interfaces = state.interfaces.values();
        Self::among(
            interfaces
                .filter(|interface| interface.is_up() && !is_virtual(interface.name()))
                .map(|interface| interface.addrs().collect()),
        )
    }

    /// For each interface, all that it has.
    fn among(interfaces: impl Iterator<Item = Vec<IpNet>>) -> Self {
        let mut link_local = Vec::new();
        let mut general = Vec::new();
        for nets in interfaces {
            let mut lasting = Vec::new();
            let mut temporary = Vec::new();
            let mut local = Vec::new();
            for net in nets {
                let mut list = &mut lasting;
                if let IpNet::V6 {
                    net,
                    scope_id,
                    flags,
                } = &net
                {
                    // Not usable yet, or not for long.
                    if flags.tentative || flags.duplicated || flags.deprecated {
                        continue;
                    }
                    if is_link_local(net.addr().into()) {
                        if *scope_id != 0 {
                            local.push(LinkLocal {
                                address: net.addr(),
                                interface: *scope_id,
                            });
                        }
                        continue;
                    }
                    if flags.temporary {
                        list = &mut temporary;
                    }
                }
                if !net.addr().is_loopback() {
                    list.push(net.addr());
                }
            }
            let has_others = !lasting.is_empty() || !temporary.is_empty();
            link_local.extend(local.into_iter().map(|local| (has_others, local)));
            // They change every day, so they are only used if there is nothing else.
            let has_v6 = lasting.iter().any(IpAddr::is_ipv6);
            general.extend(lasting);
            general.extend(temporary.into_iter().filter(|_| !has_v6));
        }
        // IPv4 comes first in this order.
        general.sort_unstable();
        general.dedup();
        link_local.sort_unstable();
        Self {
            general,
            link_local: link_local.into_iter().map(|(_, local)| local).collect(),
        }
    }

    /// What to tell others. `entered` is one that the user knows, for example of the router.
    ///
    /// Link-local ones are left out, because nobody else knows to which interface they belong.
    /// Announcements find those.
    pub(crate) fn contact(&self, opened: &Opened, entered: Option<Address>) -> Vec<Address> {
        let usable = (self.general.iter()).filter(|ip| ip.is_ipv4() || opened.has_v6);
        let own = usable.filter_map(|ip| Address::new(*ip, opened.port));
        let mut all = Vec::new();
        for address in entered.into_iter().chain(own) {
            if !all.contains(&address) && all.len() < MAX_ADDRESSES {
                all.push(address);
            }
        }
        all
    }
}

/// Everything that packets can come from, also what is not told to others.
pub(crate) fn all(state: &State) -> HashSet<IpAddr> {
    // One that is switched off keeps its addresses.
    let up = state.interfaces.values().filter(|i| i.is_up());
    let nets = up.flat_map(|i| i.addrs());
    nets.map(|net| net.addr().to_canonical()).collect()
}

/// Those that lead to others. Without containers, whose addresses come and go all the time.
pub(crate) fn outside(state: &State) -> HashSet<IpAddr> {
    let interfaces = state.interfaces.values();
    let outside = interfaces.filter(|i| i.is_up() && !is_virtual(i.name()));
    let addresses = outside.flat_map(|i| i.addrs().map(|net| net.addr()));
    addresses.filter(|ip| !ip.is_loopback()).collect()
}

/// Waits until something stays the same.
#[derive(Debug)]
pub(crate) struct Settling<T> {
    last: Option<(T, Instant)>,
    told: Option<T>,
}

impl<T: Clone + PartialEq> Settling<T> {
    pub(crate) fn new() -> Self {
        Self {
            last: None,
            told: None,
        }
    }

    pub(crate) fn see(&mut self, value: T, now: Instant) {
        if self.last.as_ref().is_none_or(|(last, _)| *last != value) {
            self.last = Some((value, now));
        }
    }

    /// When [`Settling::take`] has something.
    pub(crate) fn due(&self) -> Option<Instant> {
        let (value, since) = self.last.as_ref()?;
        let wait = if self.told.is_none() { FIRST } else { STABLE };
        (self.told.as_ref() != Some(value)).then(|| *since + wait)
    }

    pub(crate) fn take(&mut self, now: Instant) -> Option<T> {
        self.due().filter(|due| *due <= now)?;
        self.told = self.last.as_ref().map(|(value, _)| value.clone());
        self.told.clone()
    }
}

#[cfg(test)]
#[path = "addresses_tests.rs"]
mod tests;
