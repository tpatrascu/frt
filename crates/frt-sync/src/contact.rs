//! Where the devices of a space can be reached.
//!
//! Each device signs its own [`Contact`], and any member's device can pass it on. The addresses in
//! it are claims of its author, and others will send packets there. So an [`Address`] that could
//! turn these packets against the receiver or a whole network does not exist as a value.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use crate::change::{Malformed, Reader, Writer};
use crate::crypto::{
    ConnectionKey, CryptoError, DOMAIN_CONTACT, DeviceKey, DeviceSecret, Signature,
};
use crate::identity::ConnectionCert;

/// The most addresses in a contact or an invitation.
pub const MAX_ADDRESSES: usize = 8;

const V4: u8 = 4;
const V6: u8 = 6;
/// The kind, four bytes and the port.
const MIN_ADDRESS: usize = 1 + 4 + 2;

/// An address and port that others may send packets to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Address {
    ip: IpAddr,
    port: u16,
}

impl Address {
    /// `None` for port 0, and for loopback, multicast, broadcast and unspecified addresses.
    ///
    /// Also for an IPv4 address that is written as IPv6, because it could be any of these, and
    /// each address should have one form only.
    pub fn new(ip: IpAddr, port: u16) -> Option<Self> {
        let allowed = match ip {
            // Everything that begins with 0 means "this computer" or nothing.
            IpAddr::V4(ip) => {
                ip.octets()[0] != 0 && !ip.is_loopback() && !ip.is_multicast() && !ip.is_broadcast()
            }
            // `to_ipv4` also finds `::` and `::1`.
            IpAddr::V6(ip) => ip.to_ipv4().is_none() && !ip.is_multicast(),
        };
        (allowed && port != 0).then_some(Self { ip, port })
    }

    pub fn ip(self) -> IpAddr {
        self.ip
    }

    pub fn port(self) -> u16 {
        self.port
    }

    fn write_to(self, out: &mut Writer) {
        match self.ip {
            IpAddr::V4(ip) => {
                out.byte(V4);
                out.bytes(&ip.octets());
            }
            IpAddr::V6(ip) => {
                out.byte(V6);
                out.bytes(&ip.octets());
            }
        }
        out.number(self.port);
    }

    fn read_from(input: &mut Reader<'_>) -> Result<Self, Malformed> {
        let ip = match input.byte()? {
            V4 => IpAddr::V4(Ipv4Addr::from(input.array::<4>()?)),
            V6 => IpAddr::V6(Ipv6Addr::from(input.array::<16>()?)),
            kind => return Err(Malformed::UnknownCase(kind.into())),
        };
        Self::new(ip, input.number()?).ok_or(Malformed::ForbiddenAddress)
    }
}

impl From<Address> for SocketAddr {
    fn from(address: Address) -> Self {
        Self::new(address.ip, address.port)
    }
}

pub(crate) fn write_addresses(addresses: &[Address], out: &mut Writer) {
    out.length(addresses.len());
    for address in addresses {
        address.write_to(out);
    }
}

pub(crate) fn read_addresses(input: &mut Reader<'_>) -> Result<Vec<Address>, Malformed> {
    let count = input.length()?;
    if count > MAX_ADDRESSES {
        return Err(Malformed::WrongCount(count));
    }
    input.list(count, MIN_ADDRESS, Address::read_from)
}

/// How to reach a device, signed by itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Contact {
    /// Whom to expect there.
    pub cert: ConnectionCert,
    /// Where to try, at most [`MAX_ADDRESSES`]. Empty for a device that can only connect to others.
    pub addresses: Vec<Address>,
    /// Rises with every new contact of the device.
    pub number: u64,
    pub sig_by_device: Signature,
}

impl Contact {
    pub fn sign(
        device: &DeviceSecret,
        connection: ConnectionKey,
        addresses: Vec<Address>,
        number: u64,
    ) -> Result<Self, Malformed> {
        if addresses.len() > MAX_ADDRESSES {
            return Err(Malformed::WrongCount(addresses.len()));
        }
        Self::check_number(number)?;
        let cert = ConnectionCert::sign(device, connection);
        let sig_by_device = device.sign(
            DOMAIN_CONTACT,
            &Self::signed_bytes(&cert, &addresses, number),
        );
        Ok(Self {
            cert,
            addresses,
            number,
            sig_by_device,
        })
    }

    /// 0 stands for "none", and nothing could follow the highest one. Everybody tells others which
    /// numbers they have, and a message with one of these two is refused as a whole. So a single
    /// device could keep a space from exchanging anything.
    fn check_number(number: u64) -> Result<(), Malformed> {
        match number {
            0 | u64::MAX => Err(Malformed::WrongNumber(number)),
            _ => Ok(()),
        }
    }

    pub fn device(&self) -> DeviceKey {
        self.cert.device
    }

    /// Whether the device itself has said all of this. Not whether it belongs to a space.
    pub fn verify(&self) -> Result<(), CryptoError> {
        self.cert.verify()?;
        let signed = Self::signed_bytes(&self.cert, &self.addresses, self.number);
        self.device()
            .verify(DOMAIN_CONTACT, &signed, &self.sig_by_device)
    }

    /// Whether this one counts instead of `known`, which is of the same device. With the same
    /// number, the first one stays, or two of them could replace each other forever.
    pub fn replaces(&self, known: Option<&Contact>) -> bool {
        known.is_none_or(|known| known.device() == self.device() && known.number < self.number)
    }

    fn signed_bytes(cert: &ConnectionCert, addresses: &[Address], number: u64) -> Vec<u8> {
        let mut out = Writer(Vec::new());
        cert.write_to(&mut out);
        write_addresses(addresses, &mut out);
        out.long(number);
        out.0
    }

    pub fn write_to(&self, out: &mut Writer) {
        let signed = Self::signed_bytes(&self.cert, &self.addresses, self.number);
        out.length(signed.len() + self.sig_by_device.0.len());
        out.bytes(&signed);
        out.bytes(&self.sig_by_device.0);
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Writer(Vec::new());
        self.write_to(&mut out);
        out.0
    }

    pub fn read_from(input: &mut Reader<'_>) -> Result<Self, Malformed> {
        let mut rec = input.record()?;
        let contact = Self {
            cert: ConnectionCert::read_from(&mut rec)?,
            addresses: read_addresses(&mut rec)?,
            number: rec.long()?,
            sig_by_device: Signature(rec.array()?),
        };
        rec.end()?;
        Self::check_number(contact.number)?;
        Ok(contact)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Malformed> {
        let mut input = Reader(bytes);
        let contact = Self::read_from(&mut input)?;
        input.end()?;
        Ok(contact)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::ConnectionSecret;
    use crate::identity::assert_strictly_canonical;

    fn address(text: &str) -> Option<Address> {
        let address: SocketAddr = text.parse().unwrap();
        Address::new(address.ip(), address.port())
    }

    fn contact(number: u64) -> Contact {
        let device = DeviceSecret::from_seed([2; 32]);
        let connection = ConnectionSecret::from_seed([3; 32]).public();
        let addresses = ["192.168.1.7:4433", "[2001:db8::7]:4433"].map(|a| address(a).unwrap());
        Contact::sign(&device, connection, addresses.to_vec(), number).unwrap()
    }

    #[test]
    fn a_contact_decodes_to_itself_and_every_change_is_noticed() {
        let contact = contact(1);
        contact.verify().unwrap();
        assert_strictly_canonical(&contact, Contact::encode, Contact::decode);
        let bytes = contact.encode();
        // One in each byte, because checking signatures is slow without optimization.
        for at in 0..bytes.len() {
            let mut changed = bytes.clone();
            changed[at] ^= 1 << (at % 8);
            let accepted = Contact::decode(&changed).is_ok_and(|c| c.verify().is_ok());
            assert!(!accepted, "byte {at}");
        }
    }

    #[test]
    fn a_contact_needs_the_signature_of_its_own_device() {
        let good = contact(1);
        // Somebody else cannot say where the device is, even with its real certificate.
        let other = DeviceSecret::from_seed([9; 32]);
        let signed = Contact::signed_bytes(&good.cert, &good.addresses, 2);
        let forged = Contact {
            number: 2,
            sig_by_device: other.sign(DOMAIN_CONTACT, &signed),
            ..good.clone()
        };
        assert_eq!(forged.verify(), Err(CryptoError::InvalidSignature));
        // Nor under a connection key that the device has not certified.
        let device = DeviceSecret::from_seed([2; 32]);
        let mut cert = good.cert.clone();
        cert.connection = ConnectionSecret::from_seed([8; 32]).public();
        let signed = Contact::signed_bytes(&cert, &good.addresses, 2);
        let uncertified = Contact {
            sig_by_device: device.sign(DOMAIN_CONTACT, &signed),
            cert,
            number: 2,
            ..good
        };
        assert_eq!(uncertified.verify(), Err(CryptoError::InvalidSignature));
    }

    #[test]
    fn the_highest_number_wins() {
        let (old, new) = (contact(4), contact(5));
        assert!(old.replaces(None));
        assert!(new.replaces(Some(&old)));
        assert!(!old.replaces(Some(&new)));
        assert!(!new.replaces(Some(&new)));
        let other = DeviceSecret::from_seed([9; 32]);
        let other = Contact::sign(&other, new.cert.connection, vec![], 6).unwrap();
        assert!(!other.replaces(Some(&new)));
    }

    #[test]
    fn packets_cannot_be_directed_anywhere() {
        let forbidden = [
            "127.0.0.1:1",
            "127.9.9.9:1",
            "0.0.0.0:1",
            "0.1.2.3:1",
            "224.0.0.251:5353",
            "239.255.255.250:1900",
            "255.255.255.255:1",
            "192.168.1.7:0",
            "[::]:1",
            "[::1]:1",
            "[ff02::fb]:5353",
            "[ff0e::1]:1",
            "[2001:db8::7]:0",
            // The same in the clothes of IPv6.
            "[::ffff:127.0.0.1]:1",
            "[::ffff:224.0.0.251]:1",
            "[::ffff:192.168.1.7]:1",
            "[::127.0.0.1]:1",
        ];
        for text in forbidden {
            assert_eq!(address(text), None, "{text}");
            // Whoever signs it nevertheless is not heard.
            let mut out = Writer(Vec::new());
            let raw: SocketAddr = text.parse().unwrap();
            let raw = Address {
                ip: raw.ip(),
                port: raw.port(),
            };
            write_addresses(&[raw], &mut out);
            let read = read_addresses(&mut Reader(&out.0));
            assert_eq!(read, Err(Malformed::ForbiddenAddress), "{text}");
        }
        let allowed = [
            "10.0.0.1:1",
            "192.168.1.7:65535",
            "169.254.3.4:1",
            "203.0.113.9:4433",
            "[fd00::1]:1",
            "[fe80::1]:1",
            "[2001:db8::7]:4433",
        ];
        for text in allowed {
            let address = address(text).expect(text);
            assert_eq!(SocketAddr::from(address), text.parse().unwrap());
        }
    }

    #[test]
    fn a_contact_has_at_most_eight_addresses() {
        let device = DeviceSecret::from_seed([2; 32]);
        let connection = ConnectionSecret::from_seed([3; 32]).public();
        let addresses = |count| vec![address("10.0.0.1:1").unwrap(); count];
        let full = Contact::sign(&device, connection, addresses(8), 1).unwrap();
        assert_eq!(Contact::decode(&full.encode()), Ok(full));
        let more = Contact::sign(&device, connection, addresses(9), 1);
        assert_eq!(more, Err(Malformed::WrongCount(9)));
        let mut out = Writer(Vec::new());
        write_addresses(&addresses(9), &mut out);
        let read = read_addresses(&mut Reader(&out.0));
        assert_eq!(read, Err(Malformed::WrongCount(9)));
    }
}
