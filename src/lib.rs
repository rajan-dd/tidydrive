//! TidyDrive: finds exact copies and shows them. Only the safety engine (`safe`) changes the
//! tree: it moves extra copies to a Safe Bin, puts them back, and removes them when their time is over.
// Rows read from the index are short tuples, named where they are read.
#![allow(clippy::type_complexity)]

pub mod access;
pub mod auth;
pub mod beside;
pub mod config;
pub mod db;
pub mod doctor;
pub mod drive_copy;
pub mod drive_match;
pub mod drives;
pub mod explore;
pub mod export;
pub mod findings;
pub mod fsread;
pub mod gate;
pub mod homes;
pub mod immich;
pub mod index_seen;
pub mod keeper;
pub mod leave;
pub mod marks;
pub mod online;
pub mod panels;
pub mod paths;
pub mod places;
pub mod preview;
pub mod proved;
pub mod rollup;
pub mod safe;
pub mod scan;
pub mod shares;
pub mod shield;
pub mod trust;
pub mod view;
pub mod web;
pub mod web_copy;
pub mod web_drives;
pub mod web_files;
pub mod web_folders;
pub mod web_immich;
pub mod web_login;
pub mod web_ops;
pub mod web_panels;
pub mod web_people;
pub mod web_plan;
pub mod web_safe;
pub mod web_shares;
pub mod web_upload;
pub mod web_zip;
pub mod worker;
pub mod zipout;
