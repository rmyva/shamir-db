//! The mcp-jack listener of the server program, over sockets.
//!
//! The program runs as an operator runs it: a configuration file switches the
//! listener on, `jack-public-key` tells the key to pin, and the ordinary client
//! enrolls the login keys. The client is that of the mcp-jack SDK. What a request
//! does inside of the listener is tested beside it
//! (`src/engine/server/jack/tests`); here is what needs a process, a socket that
//! really closes, files and a restart.
//!
//! These tests are not in `shamir-e2e`: Cargo tells the path of a program only to
//! the tests of its own package.

mod data;
mod identity;
mod lost_reply;
mod rights;
mod stop;
mod support;
