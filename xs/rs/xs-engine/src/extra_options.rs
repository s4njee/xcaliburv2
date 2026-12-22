//! The options that travel in the OPTIONS_CONFIG frame (`feature::OPTIONS`): what a client
//! asks of each kind of peer, and how a server applies it.

use xs_wire::consts::option_tag as tag;

use crate::protocol::Options;
use crate::rsync_options::Info;

/// What a peer with `role` must hear, in the frame's order, each with the option's name for
/// an error. A local copy's peer hears `--fake-super` too: a remote one gets it from `-M`.
fn wanted(options: &Options, role: u8) -> Vec<(u8, Vec<u8>, &'static str)> {
    let local = options.local_run;
    let mut out: Vec<(u8, Vec<u8>, &'static str)> = Vec::new();
    let receiving = role == b'R';
    let level = |n: u8| vec![b'0' + n];
    if receiving {
        if let Some(map) = &options.ownership.user_map {
            out.push((tag::USERMAP, map.clone(), "--usermap"));
        }
        if let Some(map) = &options.ownership.group_map {
            out.push((tag::GROUPMAP, map.clone(), "--groupmap"));
        }
        // As rsync, which tells a remote receiver of --super only.
        if let Some(on) = options.super_user.filter(|&on| on || local) {
            out.push((tag::SUPER, level(u8::from(on)), "--super"));
        }
        if options.fuzzy > 0 {
            out.push((tag::FUZZY, level(options.fuzzy), "--fuzzy"));
        }
        if options.block_size > 0 {
            out.push((tag::BLOCK_SIZE, options.block_size.to_string().into_bytes(), "--block-size"));
        }
    }
    if options.fake_super && local {
        out.push((tag::FAKE_SUPER, level(1), "--fake-super"));
    }
    // A receiver has only the deletion to hear of.
    if options.missing_args > u8::from(receiving) {
        let name = if options.missing_args == 1 { "--ignore-missing-args" } else { "--delete-missing-args" };
        out.push((tag::MISSING_ARGS, level(options.missing_args), name));
    }
    if options.no_implied_dirs && options.relative {
        out.push((tag::NO_IMPLIED_DIRS, level(1), "--no-implied-dirs"));
    }
    if options.filters.from0 && options.filters.has_merges() {
        out.push((tag::FROM0, level(1), "--from0 for merge files"));
    }
    if let Some(charset) = &options.peer_iconv {
        out.push((tag::ICONV, charset.clone(), "--iconv"));
    }
    out
}

/// The frame's list for a peer with `role`; empty when the peer need not hear of anything.
/// `--info`'s levels go along when they are not what an
/// ordinary run shows.
pub fn for_peer(options: &Options, role: u8) -> Vec<(u8, Vec<u8>)> {
    let mut out: Vec<(u8, Vec<u8>)> = wanted(options, role).into_iter().map(|(tag, value, _)| (tag, value)).collect();
    if options.info.speaks() {
        out.push((tag::INFO, options.info.to_bytes()));
    }
    if options.delete_delay && role == b'R' {
        out.push((tag::DELETE_DELAY, vec![b'1']));
    }
    if options.soft_errors {
        out.push((tag::SOFT_ERRORS, vec![b'1']));
    }
    out
}

/// The first option a peer without the frame would miss. Messages it would not send are no
/// reason to refuse it.
pub fn first_missing(options: &Options, role: u8) -> Option<&'static str> {
    wanted(options, role).first().map(|(_, _, name)| *name)
}

/// Apply a client's list on a server; `Err` says why it cannot.
pub fn apply(options: &mut Options, list: Vec<(u8, Vec<u8>)>) -> Result<(), String> {
    for (tag, value) in list {
        let digit = match value.as_slice() {
            [digit @ b'0'..=b'9'] => digit - b'0',
            _ => 0,
        };
        match tag {
            tag::USERMAP => options.ownership.user_map = Some(value),
            tag::GROUPMAP => options.ownership.group_map = Some(value),
            tag::SUPER => options.super_user = Some(digit != 0),
            tag::FAKE_SUPER => options.fake_super = digit != 0,
            tag::FUZZY => options.fuzzy = digit.min(2),
            tag::BLOCK_SIZE => {
                options.block_size = std::str::from_utf8(&value)
                    .ok()
                    .and_then(|text| text.parse().ok())
                    .ok_or("protocol error: bad block size")?;
            }
            tag::MISSING_ARGS => options.missing_args = digit.min(2),
            tag::NO_IMPLIED_DIRS => options.no_implied_dirs = digit != 0,
            tag::ICONV => options.iconv = Some(value),
            tag::FROM0 => options.filters.from0 = true,
            tag::DELETE_DELAY => options.delete_delay = true,
            tag::SOFT_ERRORS => options.soft_errors = true,
            tag::INFO => options.info = Info::from_bytes(&value),
            other => return Err(format!("peer asks for an option this xs does not know ({other}); upgrade it")),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_peer_hears_what_it_acts_on() {
        let mut options = Options { fuzzy: 2, block_size: 700, fake_super: true, missing_args: 1, ..Options::default() };
        options.ownership.user_map = Some(b"1:2".to_vec());
        let tags = |role, local| {
            let options = Options { local_run: local, ..options.clone() };
            for_peer(&options, role).into_iter().map(|(tag, _)| tag).collect::<Vec<_>>()
        };
        assert_eq!(tags(b'R', false), [tag::USERMAP, tag::FUZZY, tag::BLOCK_SIZE]);
        assert_eq!(tags(b'R', true), [tag::USERMAP, tag::FUZZY, tag::BLOCK_SIZE, tag::FAKE_SUPER]);
        assert_eq!(tags(b'S', false), [tag::MISSING_ARGS]);
        assert_eq!(first_missing(&options, b'S'), Some("--ignore-missing-args"));

        let mut served = Options::default();
        let options = Options { local_run: true, peer_iconv: Some(b"latin1".to_vec()), ..options };
        apply(&mut served, for_peer(&options, b'R')).unwrap();
        assert_eq!((served.fuzzy, served.block_size, served.fake_super), (2, 700, true));
        assert_eq!((served.ownership.user_map.as_deref(), served.iconv.as_deref()), (Some(&b"1:2"[..]), Some(&b"latin1"[..])));
        assert!(apply(&mut served, vec![(200, Vec::new())]).is_err());
    }
}
