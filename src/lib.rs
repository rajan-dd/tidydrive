//! TidyDrive: finds exact copies in a read-only tree and shows them. It changes nothing there.
// Rows read from the index are short tuples, named where they are read.
#![allow(clippy::type_complexity)]

pub mod auth;
pub mod beside;
pub mod config;
pub mod db;
pub mod doctor;
pub mod explore;
pub mod export;
pub mod findings;
pub mod fsread;
pub mod gate;
pub mod homes;
pub mod keeper;
pub mod leave;
pub mod marks;
pub mod panels;
pub mod preview;
pub mod scan;
pub mod shield;
pub mod trust;
pub mod web;
pub mod web_panels;
pub mod web_plan;
pub mod worker;
