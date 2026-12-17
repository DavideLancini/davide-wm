//! A connection: plain TCP, or TLS by rustls (ring, the browser's root
//! certificates), with a timeout on reads and the means to cut it from
//! another thread.

use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use rustls_pki_types::ServerName;

use crate::config::{Security, Server};

pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
pub const IO_TIMEOUT: Duration = Duration::from_secs(60);

pub enum Conn {
    Plain(TcpStream),
    Tls(Box<StreamOwned<ClientConnection, TcpStream>>),
}

fn tls_config() -> Arc<ClientConfig> {
    static CONFIG: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let roots = RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
            #[allow(deprecated)]
            let provider = rustls::crypto::ring::default_provider();
            let config = ClientConfig::builder_with_provider(Arc::new(provider))
                .with_safe_default_protocol_versions()
                .expect("rustls protocol versions")
                .with_root_certificates(roots)
                .with_no_client_auth();
            Arc::new(config)
        })
        .clone()
}

fn tls(host: &str, sock: TcpStream) -> io::Result<Conn> {
    let name = ServerName::try_from(host.to_string()).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, format!("{host}: {e}")))?;
    let conn = ClientConnection::new(tls_config(), name).map_err(|e| io::Error::other(format!("TLS: {e}")))?;
    let mut s = StreamOwned::new(conn, sock);
    // Handshake now, so a bad certificate is reported here.
    while s.conn.is_handshaking() {
        s.conn.complete_io(&mut s.sock).map_err(|e| io::Error::new(e.kind(), format!("TLS to {host}: {e}")))?;
    }
    Ok(Conn::Tls(Box::new(s)))
}

impl Conn {
    pub fn connect(server: &Server) -> io::Result<Conn> {
        let addr = (server.host.as_str(), server.port).to_socket_addrs()?.next().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("{}: no address", server.host)))?;
        let sock = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT)?;
        sock.set_read_timeout(Some(IO_TIMEOUT))?;
        sock.set_write_timeout(Some(IO_TIMEOUT))?;
        sock.set_nodelay(true)?;
        match server.security {
            Security::Tls => tls(&server.host, sock),
            _ => Ok(Conn::Plain(sock)),
        }
    }

    /// Upgrades a plain connection after STARTTLS.
    pub fn upgrade(&mut self, host: &str) -> io::Result<()> {
        if let Conn::Plain(sock) = self {
            *self = tls(host, sock.try_clone()?)?;
        }
        Ok(())
    }

    fn sock(&self) -> &TcpStream {
        match self {
            Conn::Plain(s) => s,
            Conn::Tls(s) => &s.sock,
        }
    }

    pub fn set_timeout(&self, t: Option<Duration>) -> io::Result<()> {
        self.sock().set_read_timeout(t)
    }

    /// A handle another thread can use to cut the connection.
    pub fn cutter(&self) -> io::Result<TcpStream> {
        self.sock().try_clone()
    }
}

pub fn cut(s: &TcpStream) {
    let _ = s.shutdown(Shutdown::Both);
}

impl Read for Conn {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Conn::Plain(s) => s.read(buf),
            Conn::Tls(s) => s.read(buf),
        }
    }
}

impl Write for Conn {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Conn::Plain(s) => s.write(buf),
            Conn::Tls(s) => s.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Conn::Plain(s) => s.flush(),
            Conn::Tls(s) => s.flush(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reaches a public HTTPS server (the network is needed): the handshake
    /// verifies a real certificate chain against the bundled roots.
    #[test]
    #[ignore]
    fn tls_verifies_a_real_certificate() {
        let mut c = Conn::connect(&Server { host: "example.com".into(), port: 443, security: Security::Tls }).unwrap();
        c.write_all(b"HEAD / HTTP/1.0\r\nHost: example.com\r\n\r\n").unwrap();
        let mut b = [0u8; 12];
        c.read_exact(&mut b).unwrap();
        assert!(b.starts_with(b"HTTP/1."));
        let bad = Conn::connect(&Server { host: "wrong.host.badssl.com".into(), port: 443, security: Security::Tls });
        assert!(bad.is_err(), "a certificate for another name is refused");
    }
}
