//! TidyDrive: finds exact copies in a read-only tree and shows them. It changes nothing there.
// Rows read from the index are short tuples, named where they are read.
#![allow(clippy::type_complexity)]

pub mod auth;
pub mod config;
pub mod db;
pub mod doctor;
pub mod export;
pub mod findings;
pub mod fsread;
pub mod gate;
pub mod keeper;
pub mod marks;
pub mod scan;
pub mod shield;
pub mod web;
pub mod worker;
