//! The Code section end to end: an in-memory hub serving `code::routes()` on a local port, and
//! fake agentd machines connected to it over the real `/agentd` WebSocket. Only made-up data.
mod kit;

mod bench;
mod bridge;
mod handlers;
mod ingest;
mod pack;
mod sockets;
mod store;
