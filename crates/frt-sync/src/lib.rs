//! Rules for ordered changes between the devices of a space.
//!
//! Every device applies the same changes in the same order and must reach the same decision about
//! each of them. The rules therefore depend only on the change and on the rows, never on the
//! database underneath, which they see through the trait [`tx::Tx`].

pub mod apply;
pub mod carry;
pub mod change;
pub mod contact;
pub mod crypto;
pub mod decide;
pub mod envelope;
pub mod errors;
pub mod exchange;
pub mod governance;
pub mod hash;
pub mod identity;
pub mod join;
pub mod limits;
pub mod mail;
pub mod message;
pub mod names;
pub mod ordered;
pub mod outside;
pub mod pairing;
pub mod rows;
pub mod schema;
pub mod server;
pub mod snapshot;
pub mod tx;
pub mod tx_fdb;
pub mod tx_mem;
pub mod value;

#[cfg(test)]
mod bulk_tests;
#[cfg(test)]
mod carry_tests;
#[cfg(test)]
mod exchange_tests;
#[cfg(test)]
mod mail_tests;
#[cfg(test)]
mod members_tests;
#[cfg(test)]
mod names_tests;
#[cfg(test)]
mod ordered_tests;
#[cfg(test)]
mod snapshot_tests;
#[cfg(test)]
mod test_tables;
#[cfg(test)]
mod tx_tests;
