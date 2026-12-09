//! Invisium network stack. Owned by the NET track — see `docs/agents/NET.md` for the contract.

mod cache;
mod connect;
mod cookies;
mod cors;
mod decode;
mod dns;
mod doh;
mod dohwire;
mod download;
mod filename;
mod framing;
mod h2client;
mod h2conn;
mod h2frame;
mod hpack;
mod http;
mod huffman;
mod lists;
mod netdebug;
mod policy;
mod pool;
mod privnet;
mod proxy;
mod psl;
mod range;
mod referrer;
mod service;
mod stream;
mod tor;
mod types;
mod url;
mod ws;
mod wsproto;
mod wssession;

pub use filename::sanitize_file_name;
pub use psl::{registrable_domain, same_site};
pub use range::{check_range, ByteRange, RangeReply};
pub use referrer::at_most as referrer_at_most;
pub use service::{NetService, RequestHandle};
pub use stream::{body_stream, BodyReader, StreamChunk, StreamSink};
pub use types::*;
pub use url::{form_urlencode, parse_data_url, percent_decode, scheme_of, Url, UrlError};
pub use ws::WsHandle;

#[cfg(test)]
mod tests_cors;
#[cfg(test)]
mod tests_doh2;
#[cfg(test)]
mod tests_download;
#[cfg(test)]
mod tests_frames;
#[cfg(test)]
mod tests_fuzz;
#[cfg(test)]
mod tests_fuzz_h2;
#[cfg(test)]
mod tests_fuzz_hpack;
#[cfg(test)]
mod tests_fuzz_h2conn;
#[cfg(test)]
mod tests_fuzz_http;
#[cfg(test)]
mod tests_fuzz_text;
#[cfg(test)]
mod tests_fuzz_body;
#[cfg(test)]
mod tests_fuzz_ws;
#[cfg(test)]
mod tests_fuzz_regress;
#[cfg(test)]
mod tests_h2conn;
#[cfg(test)]
mod tests_h2ctl;
#[cfg(test)]
mod tests_h2flow;
#[cfg(test)]
mod tests_h2frame;
#[cfg(test)]
mod tests_h2hostile;
#[cfg(test)]
mod tests_h2srv;
#[cfg(test)]
mod tests_h2idle;
#[cfg(test)]
mod tests_h2stress;
#[cfg(test)]
mod tests_h2svc;
#[cfg(test)]
mod tests_h2tls;
#[cfg(test)]
mod tests_h2wire;
#[cfg(test)]
mod tests_http;
#[cfg(test)]
mod tests_m2;
#[cfg(test)]
mod tests_page_nav;
#[cfg(test)]
mod tests_referrer;
#[cfg(test)]
mod tests_cross_site;
#[cfg(test)]
mod tests_policy;
#[cfg(test)]
mod tests_privnet;
#[cfg(test)]
mod tests_service;
#[cfg(test)]
mod tests_stream;
#[cfg(test)]
mod tests_url;
#[cfg(test)]
mod tests_ws;
#[cfg(test)]
mod tests_ws_policy;
#[cfg(test)]
mod tests_netfix;
