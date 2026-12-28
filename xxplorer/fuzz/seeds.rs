//! Writes the starting inputs: small, valid examples of what each target reads.

use std::fs;
use std::path::PathBuf;

use xx_ops::JobControl;
use xx_ops::archive::{Format, compress};

// The crates it calls count their coverage too, which needs libFuzzer, and that needs a target.
xxplorer_fuzz::fuzz_target!(|_bytes: &[u8]| {});

fn main() {
    let corpus = PathBuf::from(std::env::args_os().nth(1).expect("the corpus directory"));
    let save = |target: &str, name: &str, bytes: &[u8]| {
        let folder = corpus.join(target);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join(name), bytes).unwrap();
    };

    let addresses = [
        "/home/me/some folder",
        "~/Downloads",
        "C:\\Users\\me\\file.txt:stream",
        "\\\\server\\share\\folder",
        "\\\\?\\UNC\\server\\share\\NUL",
        "file:///C:/a%20b/c",
        "smb://DOMAIN;user@server:445/share/folder",
        "sftp://user@[::1]:22/home",
        "nfs://server/export",
        "https://example.com/a?b=c",
        "*.jpg, [a-z]?.png\nimage.png",
        "code",
    ];
    for (index, address) in addresses.into_iter().enumerate() {
        save("paths", &index.to_string(), address.as_bytes());
        let path = PathBuf::from(address);
        let token = xx_core::path_codec::encode(path.as_os_str()).unwrap();
        save("paths", &format!("token{index}"), &token);
        let text = xx_core::path_codec::encode_text(path.as_os_str()).unwrap();
        save("paths", &format!("text{index}"), text.as_bytes());
    }
    let list: Vec<_> = addresses.into_iter().map(PathBuf::from).collect();
    let list = xx_core::path_codec::encode_list(&list).unwrap();
    save("paths", "list", &list);

    let settings = "[appearance]\ntheme = \"dark\"\naccent = \"#ff8800\"\ndensity = \"compact\"\n\
        [general]\nclick = \"single\"\n[hidden]\nnames = [\"*.bak\"]\n[downloads]\nfolder = \"/tmp\"\n";
    save("config", "settings", settings.as_bytes());
    save("config", "hidden", b"show\t@global\nhide\t/a\\nb\n");
    save(
        "config",
        "views",
        b"mode=grid;sort=name\t\nmode=list\t@global\nmode=list\t/a\n",
    );
    save(
        "config",
        "acl",
        &[
            2, 0, 0, 0, 1, 0, 7, 0, 255, 255, 255, 255, 2, 0, 5, 0, 1, 0, 0, 0,
        ],
    );
    save("config", "tags", b"red\nwork,home");

    save(
        "desktop",
        "places",
        br#"<?xml version="1.0"?><xbel><bookmark href="file:///home/me">
<title>Home</title><info><metadata owner="http://freedesktop.org"><bookmark:icon name="user-home"/>
</metadata><metadata owner="http://www.kde.org"><ID>1/0</ID><IsHidden>false</IsHidden></metadata>
</info></bookmark></xbel>"#,
    );
    save("desktop", "recent", br#"<xbel version="1.0"><bookmark href="file:///a.txt"
added="2026-01-01T00:00:00Z" modified="2026-01-01T00:00:00Z" visited="2026-01-01T00:00:00Z"><info>
<metadata owner="http://freedesktop.org"><mime:mime-type type="text/plain"/></metadata></info></bookmark>
</xbel>"#);
    save(
        "desktop",
        "app",
        b"[Desktop Entry]\nType=Application\nName=A\nName[de]=B\nExec=a %U \"b c\"\n\
        MimeType=text/plain;image/png;\nTryExec=a\n[Desktop Action x]\nName=X\nExec=x\n",
    );
    save(
        "desktop",
        "thumbnailer",
        b"[Thumbnailer Entry]\nTryExec=t\nExec=t %i %o %s\nMimeType=image/png;\n",
    );
    save(
        "desktop",
        "menus",
        b"[Show]\na=false\n[Colors:View][Inactive]\nBackgroundNormal=1,2,3\n",
    );
    save(
        "desktop",
        "unit",
        b"[Unit]\nAfter=a.target\n[Service]\nExecStart=/bin/true\n[Timer]\nOnCalendar=daily\n",
    );

    save(
        "system",
        "mounts",
        b"36 35 98:0 /a\\040b /mnt rw,noatime master:1 - ext4 /dev/sda1 rw\n",
    );
    save(
        "system",
        "fstab",
        b"/dev/sdb1 /media/me vfat user,noauto 0 0\n",
    );
    save(
        "system",
        "git",
        b"1 .M N... 100644 100644 100644 a b src/a.rs\0? src/new\0! src/old\0",
    );
    save("system", "plist", br#"<plist version="1.0"><dict><key>system-entities</key><array><dict>
<key>mount-point</key><string>/Volumes/A</string></dict></array><key>encrypted</key><true/></dict></plist>"#);
    save("system", "txt", b"\x0bmodel=Mac14\x03a=b");
    save("system", "wsd", br#"<s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope"><s:Body>
<d:ProbeMatches><d:ProbeMatch><a:Address>urn:uuid:1</a:Address><d:XAddrs>http://1.2.3.4:5357/x</d:XAddrs>
</d:ProbeMatch></d:ProbeMatches><pub:Computer>NAME/Workgroup:HOME</pub:Computer></s:Body></s:Envelope>"#);
    save(
        "system",
        "zpool",
        b"  scan: scrub repaired 0B in 00:01:02 with 0 errors on Sun Jan  4 00:25:03 2026\n\
        config:\n\ttank  ONLINE  0 0 0\n\t  /dev/sda1  ONLINE 0 0 0\n",
    );
    save(
        "system",
        "btrfs",
        b"Scrub started: Sun Jan  4 00:25:03 2026\nStatus: finished\nDuration: 0:01:02\n",
    );
    save(
        "system",
        "backups",
        b"/Volumes/B/2026-01-02-030405.backup\ncom.apple.TimeMachine.2026-01-02-030405.local\n",
    );

    save(
        "models",
        "text.stl",
        b"solid a\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 1 0 0\n\
        vertex 0 1 0\nendloop\nendfacet\nendsolid a\n",
    );
    let mut stl = vec![0; 80];
    stl.extend(1u32.to_le_bytes());
    for number in [0f32, 0., 1., 0., 0., 0., 1., 0., 0., 0., 1., 0.] {
        stl.extend(number.to_le_bytes());
    }
    stl.extend([0, 0]);
    save("models", "binary.stl", &stl);
    let json = br#"{"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],
"nodes":[{"mesh":0,"translation":[1,2,3],"children":[]}],"meshes":[{"primitives":[{"attributes":
{"POSITION":0},"indices":1}]}],"accessors":[{"bufferView":0,"componentType":5126,"count":3,
"type":"VEC3"},{"bufferView":1,"componentType":5123,"count":3,"type":"SCALAR"}],"bufferViews":[
{"buffer":0,"byteLength":36},{"buffer":0,"byteOffset":36,"byteLength":6}],"buffers":[{"byteLength":44}]}"#;
    let mut numbers: Vec<u8> = [0f32, 0., 0., 1., 0., 0., 0., 1., 0.]
        .iter()
        .flat_map(|number| number.to_le_bytes())
        .collect();
    numbers.extend([0, 0, 1, 0, 2, 0, 0, 0]);
    save("models", "gltf", &[&json[..], &[0], &numbers].concat());
    let mut text = json.to_vec();
    text.resize(text.len().next_multiple_of(4), b' ');
    let mut glb = b"glTF\x02\0\0\0".to_vec();
    glb.extend((28 + text.len() as u32 + numbers.len() as u32).to_le_bytes());
    for (kind, part) in [(b"JSON", &text), (b"BIN\0", &numbers)] {
        glb.extend((part.len() as u32).to_le_bytes());
        glb.extend(kind);
        glb.extend(part);
    }
    save("models", "glb", &glb);

    save(
        "text",
        "json",
        br#"{"a":[1,2.5,null,true,"x\u00e9"],"b":{"c":{}}}"#,
    );
    save(
        "text",
        "yaml",
        b"a: &x [1, 2]\nb: *x\nc:\n  - d: |\n      text\n---\nsecond: 1\n",
    );
    save(
        "text",
        "toml",
        b"a = 1\n[b]\nc = 2026-01-01\n[[d]]\ne = 'f'\n",
    );
    save("text", "csv", b"a;b;c\n1;\"2\n;3\";4\n");
    save("text", "utf16", b"\xff\xfea\0,\0b\0\n\0");
    save("text", "ncdu", br#"[1,2,{"progname":"ncdu","progver":"2.0","timestamp":1},[{"name":"/a",
"asize":4096,"dsize":4096,"dev":1},{"name":"f","asize":3,"dsize":4096,"ino":2,"hlnkc":true,"nlink":2},
[{"name":"d","excluded":"pattern"}]]]"#);
    save(
        "text",
        "magic",
        b"MIME-Magic\0\n[50:image/png]\n>0=\0\x04\x89PNG\n1>4=\0\x02\r\n\n",
    );

    let work = tempfile::tempdir().unwrap();
    let folder = work.path().join("folder");
    fs::create_dir_all(folder.join("inner")).unwrap();
    fs::write(folder.join("a.txt"), "some text\n".repeat(20)).unwrap();
    fs::write(folder.join("inner/ü"), "").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("../a.txt", folder.join("inner/link")).unwrap();
    let formats = [
        ("zip", Format::Zip),
        ("tar", Format::Tar),
        ("tar.gz", Format::TarGzip),
        ("tar.bz2", Format::TarBzip2),
        ("tar.xz", Format::TarXz),
        ("tar.zst", Format::TarZstd),
    ];
    for (name, format) in formats {
        let out = work.path().join(format!("a.{name}"));
        let paths = [folder.clone()];
        compress(&paths, &out, format, &JobControl::default(), |_| Ok(())).unwrap();
        save("archive", name, &fs::read(&out).unwrap());
    }

    let mut files = 2u32.to_le_bytes().to_vec();
    for name in ["folder", "folder\\file.txt"] {
        let mut item = vec![0; 592];
        item[0] = 0x64;
        item[36] = if name == "folder" { 0x10 } else { 0x20 };
        item[63] = 1;
        item[68] = 9;
        for (at, unit) in name.encode_utf16().enumerate() {
            item[72 + 2 * at..][..2].copy_from_slice(&unit.to_le_bytes());
        }
        files.extend(item);
    }
    save("drops", "files", &files);
    #[cfg(windows)]
    save(
        "drops",
        "shortcut",
        &xx_winapi::shortcut::encode(r"C:\Windows\notepad.exe".as_ref()).unwrap(),
    );
}
