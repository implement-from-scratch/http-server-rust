//! A static file server on Linux epoll, ported from http-server-c.

pub mod connection;
pub mod parser;
pub mod path;
pub mod response;
pub mod server;
pub mod sys;
