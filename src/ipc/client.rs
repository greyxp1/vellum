use std::fs::File;
use std::io::ErrorKind::{ConnectionRefused, NotFound, WouldBlock};
use std::io::{IoSlice, IsTerminal, Read, Seek, Write};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::net::UnixDatagram;
use std::time::Duration;

use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags};

use super::{MAX_FDS, control_socket_addresses};
use crate::cli::Command;

const SOCKET_TIMEOUT: Duration = Duration::from_secs(1);
// The overlay replies once it has decoded the image.
const EDIT_TIMEOUT: Duration = Duration::from_secs(10);

/// Opens an image in the overlay and, with `stdout`, waits to print the result.
pub(crate) fn edit(command: &Command, image: &str, stdout: bool) -> Result<(), String> {
    let open = || File::open(image).map_err(|error| format!("could not open {image}: {error}"));
    if !stdout {
        return request(command, &[open()?.as_fd()]);
    }
    let mut output = std::io::stdout().lock();
    if output.is_terminal() {
        return Err("stdout is a terminal, so redirect or pipe the image".into());
    }
    let mut file = rustix::fs::memfd_create("vellum-image", rustix::fs::MemfdFlags::CLOEXEC)
        .map(File::from)
        .map_err(|error| format!("could not create a temporary image: {error}"))?;
    if image == "-" {
        std::io::copy(&mut std::io::stdin().lock(), &mut file)
    } else {
        std::io::copy(&mut open()?, &mut file)
    }
    .and_then(|_| file.rewind())
    .map_err(|error| format!("could not read the image: {error}"))?;

    let (mut finished, signal) =
        std::io::pipe().map_err(|error| format!("could not create a pipe: {error}"))?;
    request(command, &[file.as_fd(), signal.as_fd()])?;
    // Only the overlay's copy may keep the pipe open.
    drop(signal);
    finished
        .read_exact(&mut [0])
        .map_err(|_| "the overlay stopped before the edit was finished")?;
    file.rewind()
        .and_then(|()| std::io::copy(&mut file, &mut output))
        .and_then(|_| output.flush())
        .map_err(|error| format!("could not write the image: {error}"))
}

/// Sends a command that the overlay confirms.
pub(crate) fn request(command: &Command, fds: &[BorrowedFd<'_>]) -> Result<(), String> {
    match send(command, fds, true)?.as_deref() {
        Some("ok") => Ok(()),
        Some(_) => Err("invalid command response".into()),
        None => Err("overlay is not running".into()),
    }
}

/// Sends a command and, with `reply`, returns the overlay's response or `None`
/// when the overlay is not running.
pub(crate) fn send(
    command: &Command,
    fds: &[BorrowedFd<'_>],
    reply: bool,
) -> Result<Option<String>, String> {
    let addresses = control_socket_addresses()?;
    let socket = UnixDatagram::unbound().map_err(|error| error.to_string())?;
    let missing = |error: &std::io::Error| matches!(error.kind(), ConnectionRefused | NotFound);
    if reply {
        // Credentials make the kernel autobind a unique address for the reply.
        rustix::net::sockopt::set_socket_passcred(&socket, true)
            .map_err(|error| format!("could not enable control socket credentials: {error}"))?;
    }
    let connected = socket
        .set_write_timeout(Some(SOCKET_TIMEOUT))
        .and_then(|()| match socket.connect_addr(&addresses[0]) {
            Err(error) if missing(&error) => socket.connect_addr(&addresses[1]),
            connected => connected,
        });
    match connected {
        Err(error) if reply && missing(&error) => return Ok(None),
        Err(error) => return Err(format!("could not connect to the overlay: {error}")),
        Ok(()) if !reply => {}
        Ok(()) => socket
            .set_read_timeout(Some(if matches!(command, Command::Edit { .. }) {
                EDIT_TIMEOUT
            } else {
                SOCKET_TIMEOUT
            }))
            .map_err(|error| format!("could not configure control socket: {error}"))?,
    }
    let not_running = |error: &std::io::Error| reply && error.kind() == ConnectionRefused;
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MAX_FDS))];
    let mut ancillary = SendAncillaryBuffer::new(&mut space);
    if !fds.is_empty() {
        ancillary.push(SendAncillaryMessage::ScmRights(fds));
    }
    let message = command.serialize();
    let message = [IoSlice::new(message.as_bytes())];
    match rustix::net::sendmsg(&socket, &message, &mut ancillary, SendFlags::empty())
        .map_err(std::io::Error::from)
    {
        Err(error) if not_running(&error) => return Ok(None),
        Err(error) => return Err(format!("could not send command: {error}")),
        Ok(_) if !reply => return Ok(None),
        Ok(_) => {}
    }

    let mut response = [0; crate::cli::MAX_COMMAND_SIZE];
    let size = match socket.recv(&mut response) {
        Ok(size) => size,
        Err(error) if not_running(&error) => return Ok(None),
        Err(error) if error.kind() == WouldBlock => {
            return Err("the overlay did not respond".into());
        }
        Err(error) => return Err(format!("could not receive overlay response: {error}")),
    };
    if size == response.len() {
        return Err("overlay response is too large".into());
    }
    let response =
        String::from_utf8(response[..size].to_vec()).map_err(|_| "invalid overlay response")?;
    if let Some(error) = response.strip_prefix("error:") {
        return Err(error.into());
    }
    Ok(Some(response))
}
