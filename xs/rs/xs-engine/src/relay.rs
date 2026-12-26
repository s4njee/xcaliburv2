//! F11: a copy between two hosts, `xs hostA:src/ hostB:dst/`, which rsync refuses.
//!
//! The client starts a sender on A and a receiver on B, each as it would for a pull and a
//! push, and passes the frames between them. Neither server can tell: each talks to what it
//! takes for a client. The client keeps for itself what a server sends only to its client:
//! the receiver's file events, progress and messages, printed here as a push prints them.
//!
//! An `s3://` address (F12) is such a host too: its server runs on this computer.
//!
//! With `--direct`, the receiver connects to the sender itself (F9's connections, opened by
//! B instead of the client), and only the control frames pass through the client. When B
//! cannot reach A, the file data goes through the client, said once.

use std::ffi::{OsStr, OsString};
use std::io::{self, Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::sync::atomic::Ordering;

use xs_wire::output::{OutputEvent, ProgressAck};
use xs_wire::{Decoder, Frame};

use crate::protocol::{feature, frame_type, msg_kind};
use crate::rsync_options::Topic;
use crate::{cli, direct, errors, output, progress, protocol, Peer, WireInput};

/// Bits that only one end of a transfer acts on, so the two servers may differ in them:
/// asked of the receiver (or the sender, for `--copy-devices`, `-k` and `--copy-unsafe-links`) as a
/// push or pull asks.
const ONE_SIDED: u64 = feature::PROGRESS_ACK
    | feature::SPARSE
    | feature::FSYNC
    | feature::PREALLOCATE
    | feature::WRITE_DEVICES
    | feature::COPY_DEVICES
    | feature::DEST_INDEX
    | feature::COPY_DIRLINKS
    | feature::COPY_UNSAFE_LINKS
    | feature::KEEP_DIRLINKS
    | feature::LAYOUT
    | feature::LINK_DEST
    | feature::DELETE_GUARD
    | feature::DRY_RUN
    | feature::DIRECT_TCP
    | feature::DIRECT_RELAY
    | feature::TOTALS;

/// Bits a relayed transfer never asks for: the journal and the transport's own data pipes
/// need the client to be one of the ends.
const NOT_RELAYED: u64 = feature::JOURNAL | feature::DATA_STREAMS;

/// Run `cli.paths` as a copy from the sources' host to the destination's host.
pub(crate) fn run(cli: &mut cli::Cli, specs: &[cli::RemoteSpec], files_content: &[u8], progress_on: bool) -> io::Result<i32> {
    let (dest, sources) = specs.split_last().expect("a source and a destination");
    if sources.iter().any(|spec| !spec.remote) {
        eprintln!("xs: a copy to another host takes its sources from one host, or from this machine: not both");
        return Ok(1);
    }
    if sources.iter().any(|spec| spec.host != sources[0].host || spec.iroh != sources[0].iroh) {
        eprintln!("xs: the sources of a copy between two hosts must all be on one host");
        return Ok(1);
    }
    let source = &sources[0];
    // rsync refuses two remote ends, so there is nothing to fall back to.
    cli.fallback = Some(false);
    // As a push: the receiver's events are this client's to print.
    cli.options.pushing = true;
    let direct = cli.options.direct;
    cli.options.direct = false;

    // The controller doesn't seal these streams. Ask both servers for AES hardware so
    // the intersection reflects the two data endpoints' capabilities.
    let direct_capabilities = if direct { feature::DIRECT_KEYS_V2 | feature::AES_HARDWARE } else { 0 };
    let receiving = crate::client_advertised(&cli.options, cli.verbose, b'R') & !NOT_RELAYED
        | feature::TOTALS
        | direct_capabilities
        | if direct { feature::DIRECT_RELAY } else { 0 };
    let sending = crate::client_advertised(&cli.options, cli.verbose, b'S') & !NOT_RELAYED
        | direct_capabilities
        | if direct { feature::DIRECT_TCP } else { 0 };
    let dest_paths = [OsString::from_vec(dest.path.clone())];
    let source_paths: Vec<OsString> = sources.iter().map(|spec| OsString::from_vec(spec.path.clone())).collect();

    // The receiver first: the sender then asks only for what it can keep, so the two agree
    // unless the sender has less. Then the receiver is asked again, for what the sender has.
    let transport = |spec: &cli::RemoteSpec| {
        if cli::object_url(OsStr::from_bytes(&spec.path)) && spec.host.is_empty() {
            crate::PeerTransport::Objects
        } else if spec.iroh {
            crate::PeerTransport::Iroh
        } else {
            crate::PeerTransport::Ssh
        }
    };
    let open_receiver = |cli: &cli::Cli, wanted: u64| {
        crate::open_peer(cli, &dest.host, transport(dest), b'R', &dest_paths, wanted, files_content)
    };
    let mut receiver = match open_receiver(cli, receiving)? {
        Ok(peer) => peer,
        Err(code) => return Ok(code),
    };
    let mut destination_transport = crate::transport::snapshot();
    let mut sender = match crate::open_peer(
        cli,
        &source.host,
        transport(source),
        b'S',
        &source_paths,
        sending & (receiver.features | ONE_SIDED),
        files_content,
    )? {
        Ok(peer) => peer,
        Err(code) => {
            receiver.stop();
            return Ok(code);
        }
    };
    let source_transport = crate::transport::snapshot();
    if sender.features & !ONE_SIDED != receiver.features & !ONE_SIDED {
        receiver.stop();
        receiver = match open_receiver(cli, receiving & (sender.features | ONE_SIDED))? {
            Ok(peer) => peer,
            Err(code) => {
                sender.stop();
                return Ok(code);
            }
        };
        destination_transport = crate::transport::snapshot();
        if sender.features & !ONE_SIDED != receiver.features & !ONE_SIDED {
            eprintln!("xs: protocol error: the two hosts' xs could not agree on the protocol's features");
            receiver.stop();
            sender.stop();
            return Ok(2);
        }
    }
    cli.options.delta_seed = crate::delta::session_seed(sender.features & receiver.features).inspect_err(|_| {
        receiver.stop();
        sender.stop();
    })?;
    if cli.files_from_remote.is_some() {
        eprintln!("xs: --files-from=HOST:PATH needs a local source or destination");
        return Ok(1);
    }
    cli.options.free_space = false;
    // Both ends or neither: NEED and DIR go from the one to the other.
    let both = receiver.extended & sender.extended;
    cli.options.keep_large &= both & xs_wire::consts::extended::KEEP_LARGE != 0;
    cli.options.device_numbers &= both & xs_wire::consts::extended::DEVICE_NUMBERS != 0;
    let mac = xs_wire::consts::extended::MAC_ACLS;
    let (to_mac, from_mac) = (receiver.extended & mac != 0, sender.extended & mac != 0);
    if to_mac != from_mac {
        crate::warn_other_acls(cli);
    }
    // Each end hears which sort of ACL the other has.
    cli.options.want_mac_acls = cli.options.acls && from_mac;
    let configured = match crate::configure_peer(&mut receiver, cli, b'R', files_content)? {
        Ok(()) => {
            cli.options.want_mac_acls = cli.options.acls && to_mac;
            crate::configure_peer(&mut sender, cli, b'S', files_content)?
        }
        refused => refused,
    };
    if let Err(code) = configured {
        receiver.stop();
        sender.stop();
        return Ok(code);
    }
    if direct {
        if let Err(code) = connect_direct(cli, &mut sender, &mut receiver)? {
            receiver.stop();
            sender.stop();
            return Ok(code);
        }
    } else if cli.verbose > 1 {
        eprintln!("xs: file data passes through this machine");
    }
    sender.input.get_mut().finish_setup();
    receiver.input.get_mut().finish_setup();
    crate::transport::record_relay(source_transport, destination_transport);

    if cli.verbose >= 0 && cli.options.info.at(Topic::Flist, cli.verbose) > 0 {
        progress::ui_write(false, b"sending incremental file list\n");
    }
    progress::stats().acknowledged.store(receiver.features & feature::PROGRESS_ACK != 0, Ordering::Relaxed);
    if !direct {
        // The data passes through here: what this end reads of it sets the pace.
        crate::context::with(|context| context.live.attach(&sender.control, true, cli.options.bwlimit));
    }
    if progress_on {
        progress::start(progress::Settings {
            mode: cli.progress_mode,
            pushing: true,
            compress: cli.options.compress,
            dry_run: cli.options.dry_run,
            full_screen: cli.full_screen_title(),
        });
    }
    let mut events = output::Output::new(&cli.options, cli.verbose);
    let Peer {
        child: mut sender_child,
        control: sender_control,
        watchdog: _sender_watchdog,
        input: mut sender_input,
        output: sender_output,
        ..
    } = sender;
    let Peer {
        child: mut receiver_child,
        control: receiver_control,
        watchdog: _receiver_watchdog,
        input: mut receiver_input,
        output: receiver_output,
        features: receiving,
        extended: receiver_extended,
        ..
    } = receiver;
    let digests = receiver_extended & xs_wire::consts::extended::FILE_DIGESTS != 0;
    let code = std::thread::scope(|scope| {
        let from_sender = &mut sender_input;
        let control = &receiver_control;
        let forward = crate::context::spawn_scoped(scope, move || {
            let mut ending = Ending::default();
            relay(from_sender, receiver_output, control, &mut ending, |_, _| Ok(true));
            ending
        });
        let mut ending = Ending::default();
        relay(&mut receiver_input, sender_output, &sender_control, &mut ending, |frame, ending| {
            keep_from_receiver(frame, ending, &mut events, receiving, digests)
        });
        let from_sender = forward.join().unwrap_or_default();
        ending.fatal.or(from_sender.fatal).or(ending.done)
    });
    events.flush();
    let sender_status = sender_child.wait()?;
    let receiver_status = receiver_child.wait()?;
    let code = match code {
        Some(code) => code,
        None => [receiver_status.code(), sender_status.code()].into_iter().flatten().find(|&code| code != 0).unwrap_or(12),
    };
    let finished = matches!(code, 0 | 23 | 24 | 25);
    if progress_on {
        progress::stop(finished, code);
    }
    if finished {
        let text = progress::summary(cli.summary_level(cli.verbose), cli.options.dry_run, cli.human > 0);
        progress::ui_write(false, text.as_bytes());
        crate::logfile::totals(&progress::summary(cli.summary_level(cli.verbose_given), cli.options.dry_run, cli.human > 0));
    }
    Ok(code)
}

/// `--direct` between two hosts: the sender listens as for a pull, the receiver connects to
/// what it offers, and the sender learns whether every connection came up. A receiver that
/// agreed to connect is always sent an offer, a declined one when the sender has none.
/// `Err` is the exit code when a server stopped the transfer instead, said already.
fn connect_direct(cli: &cli::Cli, sender: &mut Peer, receiver: &mut Peer) -> io::Result<Result<(), i32>> {
    let offering = sender.features & feature::DIRECT_TCP != 0;
    let connecting = receiver.features & feature::DIRECT_RELAY != 0;
    let streams = direct::streams(cli.options.jobs);
    let offer = if offering {
        xs_wire::write_frame(
            &mut sender.output,
            frame_type::DIRECT_REQUEST,
            &direct::encode_request(streams, cli.options.direct_port),
        )?;
        sender.output.flush()?;
        match answer(sender, frame_type::DIRECT_OFFER)? {
            Ok(payload) => Some(payload),
            Err(code) => return Ok(Err(code)),
        }
    } else {
        None
    };
    let address = match &offer {
        Some(payload) => direct::Offer::parse(payload.as_ref())?.0,
        None => None,
    };
    let result = if connecting {
        match offer {
            Some(payload) => direct::relay_offer(&mut receiver.output, streams, payload.as_ref())?,
            None => direct::Offer::declined().write(&mut receiver.output, Some(streams))?,
        }
        let done = match answer(receiver, frame_type::DIRECT_DONE)? {
            Ok(payload) => payload,
            Err(code) => return Ok(Err(code)),
        };
        let done = done.as_ref();
        match done.first() {
            Some(1) => Ok(()),
            Some(0) => Err(format!("from the receiving host, {}", String::from_utf8_lossy(&done[1..]))),
            _ => return protocol::bad("protocol error: malformed direct result"),
        }
    } else {
        Err("the receiving host's xs cannot connect for it".to_string())
    };
    if offering {
        xs_wire::write_frame(&mut sender.output, frame_type::DIRECT_DONE, &[u8::from(result.is_ok())])?;
        sender.output.flush()?;
    }
    let result = if offering {
        result
    } else {
        Err("the sending host cannot offer it (it needs xs with --direct support, reached over ssh)".to_string())
    };
    match result {
        Ok(()) if cli.verbose > 1 => {
            let to = address.map_or_else(String::new, |address| address.to_string());
            let suite = direct::Suite::from_features(sender.features);
            eprintln!("xs: --direct: file data on {streams} TCP connections from the receiving host to {to} ({})", suite.name());
        }
        Ok(()) => {}
        Err(text) if cli.verbose >= 0 => eprintln!("xs: --direct: {text}; file data passes through this machine"),
        Err(_) => {}
    }
    Ok(Ok(()))
}

/// The frame of `kind` a server answers with, past its messages. `Err` is the exit code of
/// a fatal message, printed.
fn answer(peer: &mut Peer, kind: u8) -> io::Result<Result<direct::HandshakePayload, i32>> {
    let keepalive = peer.control.keepalive_enabled();
    loop {
        let Some((received, payload)) = direct::read_handshake(&mut peer.input, keepalive, peer.features)? else {
            return protocol::bad("connection closed during the direct handshake");
        };
        if received == frame_type::MSG {
            let message = xs_wire::Message::decode(payload.as_ref()).map_err(protocol::decode_err)?;
            if let Some(code) = print_message(&message) {
                return Ok(Err(code));
            }
            continue;
        }
        if received != kind {
            return protocol::bad(format!("protocol error: unexpected frame {received} during the direct handshake"));
        }
        return Ok(Ok(payload));
    }
}

/// Print a server's message here, as its client. The code is a fatal message's.
fn print_message(message: &xs_wire::Message) -> Option<i32> {
    if message.text.is_empty() {
    } else if message.kind == msg_kind::OUT {
        output::info(&message.text);
    } else {
        progress::eprint(&format!("xs: {}", message.text));
    }
    (message.kind == msg_kind::FATAL).then_some(message.code as i32)
}

/// What one direction of the relay learned: the code a fatal message or the receiver's DONE
/// carried, the first one wins.
#[derive(Default)]
struct Ending {
    fatal: Option<i32>,
    done: Option<i32>,
}

/// The receiver's frames the client acts on: its events and progress stay here, and its
/// DONE is read here on its way to the sender. True passes the frame on.
fn keep_from_receiver(
    frame: &Frame,
    ending: &mut Ending,
    events: &mut output::Output,
    features: u64,
    digests: bool,
) -> io::Result<bool> {
    match frame.kind {
        frame_type::OUTPUT => {
            events.push(OutputEvent::decode_with(&frame.payload, features, digests).map_err(protocol::decode_err)?);
            Ok(false)
        }
        frame_type::TOTALS => {
            let mut d = Decoder::new(&frame.payload);
            let stats = progress::stats();
            for counter in [
                &stats.files_seen,
                &stats.dirs_seen,
                &stats.links_seen,
                &stats.specials_seen,
                &stats.bytes_seen,
                &stats.done_files,
                &stats.done_bytes,
                &stats.matched_bytes,
            ] {
                counter.store(d.var().map_err(protocol::decode_err)?, Ordering::Relaxed);
            }
            Ok(false)
        }
        frame_type::PROGRESS => {
            let ack = ProgressAck::decode(&frame.payload, features)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "protocol error: malformed progress acknowledgment"))?;
            crate::transfer::record_totals(ack.bytes, ack.files);
            Ok(false)
        }
        frame_type::DONE => {
            // code, then files, directories, links and specials created, then deleted.
            let mut d = Decoder::new(&frame.payload);
            let code = d.var().map_err(protocol::decode_err)?;
            let counts: Vec<u64> = (0..5).map_while(|_| d.var().ok()).collect();
            if let Some(&deleted) = counts.get(4) {
                crate::transfer::record_deleted(deleted);
            }
            if counts.len() >= 4 {
                progress::created(counts[0], counts[1], counts[2], counts[3]);
            }
            ending.done.get_or_insert(i32::try_from(code).unwrap_or(12));
            Ok(true)
        }
        _ => Ok(true),
    }
}

/// Copy frames from `input` to `output` until `input` ends, then close `output`. A server's
/// messages are printed here instead of passed on: the other server would print them on its
/// own standard error, which ssh brings here too. A fatal one is passed on without its
/// text, so the other end stops. Once `output` cannot be written, frames are read and
/// dropped, so the server writing them is not blocked before it sees the end.
fn relay<R, W>(
    input: &mut xs_wire::io_control::ActivityReader<WireInput<R>>,
    mut output: W,
    control: &xs_wire::io_control::IoControl,
    ending: &mut Ending,
    mut keep: impl FnMut(&Frame, &mut Ending) -> io::Result<bool>,
) where
    R: Read,
    W: Write,
{
    let mut open = true;
    loop {
        let frame = match xs_wire::frame::read_frame_with_kind_limit(input, |kind| protocol::frame_limit(kind, u64::MAX)) {
            Ok(Some(frame)) => frame,
            Ok(None) => break,
            Err(error) => {
                if ending.fatal.is_none() && open {
                    progress::eprint(&format!("xs: {error}"));
                    ending.fatal = Some(12);
                }
                break;
            }
        };
        // A fatal message's payload, without its text.
        let mut quiet: Option<Vec<u8>> = None;
        let pass = if frame.kind == frame_type::MSG {
            match crate::errors::say_record(&frame.payload) {
                // Either end's record is the client's to say, and not the other end's business.
                Ok(true) => false,
                _ => match xs_wire::Message::decode(&frame.payload) {
                    Ok(message) => match print_message(&message) {
                        Some(code) => {
                            ending.fatal.get_or_insert(code);
                            quiet = Some(xs_wire::Message { text: String::new(), ..message }.encode());
                            true
                        }
                        None => false,
                    },
                    Err(_) => true,
                },
            }
        } else {
            match keep(&frame, ending) {
                Ok(pass) => pass,
                Err(error) => {
                    progress::eprint(&format!("xs: {}", errors::describe(&error)));
                    ending.fatal.get_or_insert(2);
                    true
                }
            }
        };
        if pass && open {
            control.begin_write();
            open = xs_wire::write_frame(&mut output, frame.kind, quiet.as_deref().unwrap_or(&frame.payload)).is_ok();
            // Flush once nothing more has arrived, so a burst of frames goes out together.
            if open && input.get_ref().buffer().is_empty() {
                open = output.flush().is_ok();
            }
            control.note_write(true);
        }
    }
    let _ = output.flush();
    // Dropping `output` closes the other server's input: the end it waits for.
}
