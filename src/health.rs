//! The health check: asking a running server whether it answers.

use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::time::Duration;

use anyhow::{Context, Result, bail};

const PATIENCE: Duration = Duration::from_secs(3);

/// Where a server listening on `listen` is reached from its own machine.
pub fn on_this_machine(listen: SocketAddr) -> SocketAddr {
    SocketAddr::from((Ipv4Addr::LOCALHOST, listen.port()))
}

/// Ask the server at `address` for `/up`. Anything but a 200 is an error.
pub fn check(address: SocketAddr) -> Result<()> {
    let mut stream =
        TcpStream::connect_timeout(&address, PATIENCE).with_context(|| format!("nothing answers at {address}"))?;
    stream.set_read_timeout(Some(PATIENCE))?;
    stream.set_write_timeout(Some(PATIENCE))?;
    stream.write_all(b"GET /up HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")?;

    let mut status = String::new();
    BufReader::new(stream).read_line(&mut status)?;

    if status.split_whitespace().nth(1) != Some("200") {
        bail!("the server at {address} answered `{}`", status.trim());
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{testing, web};

    #[test]
    fn the_server_is_asked_on_its_own_machine_whatever_address_it_listens_on() {
        assert_eq!(
            on_this_machine("0.0.0.0:80".parse().unwrap()),
            "127.0.0.1:80".parse().unwrap()
        );
    }

    #[test]
    fn a_running_server_is_up_and_a_stopped_one_is_not() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let listener = runtime.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
        let address = listener.local_addr().unwrap();
        let (_dmi, app, _clock) = testing::app();
        runtime.spawn(async move { axum::serve(listener, web::router(app)).await });

        check(address).unwrap();

        drop(runtime);

        assert!(check(address).is_err());
    }

    #[test]
    fn a_server_that_answers_with_an_error_is_not_up() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n")
                .unwrap();
        });

        let error = check(address).unwrap_err();
        server.join().unwrap();

        assert_eq!(
            error.to_string(),
            format!("the server at {address} answered `HTTP/1.1 503 Service Unavailable`")
        );
    }
}
