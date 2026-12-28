use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use super::*;

/// The paths and files of a server. Folders end with a slash.
type Files = Arc<Mutex<BTreeMap<String, Vec<u8>>>>;

/// Base64 of "me:secret \"1\"".
const ACCOUNT: &str = "Basic bWU6c2VjcmV0ICIxIg==";
const PASSWORD: &str = "secret \"1\"";
const FILE: &str = "abcdefgh23456789.dwsync";

/// A server with a folder at `/dav/`, as others see it.
fn server(folders: &[&str]) -> (String, Files) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let folders = folders.iter().map(|path| (path.to_string(), Vec::new()));
    let files: Files = Arc::new(Mutex::new(folders.collect()));
    let shared = files.clone();
    // Ends with the tests.
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            serve(stream.unwrap(), &shared);
        }
    });
    (address, files)
}

fn serve(stream: TcpStream, files: &Files) {
    let mut input = BufReader::new(&stream);
    let mut line = || {
        let mut line = String::new();
        input.read_line(&mut line).unwrap();
        line.trim_end().to_string()
    };
    let first = line();
    let headers: Vec<String> = std::iter::repeat_with(line)
        .take_while(|l| !l.is_empty())
        .collect();
    let header = |name: &str| {
        let mut headers = headers.iter().filter_map(|line| line.split_once(": "));
        headers
            .find(|h| h.0.eq_ignore_ascii_case(name))
            .map(|h| h.1)
    };
    let mut parts = first.split(' ');
    let (method, path) = (parts.next().unwrap(), parts.next().unwrap());
    if header("expect").is_some() {
        (&stream)
            .write_all(b"HTTP/1.1 100 Continue\r\n\r\n")
            .unwrap();
    }
    let length = header("content-length").map_or(0, |n| n.parse().unwrap());
    let mut body = vec![0; length];
    input.read_exact(&mut body).unwrap();

    let mut files = files.lock().unwrap();
    let parent = path.trim_end_matches('/').rfind('/');
    let parent = parent.map_or("", |end| &path[..=end]);
    let (status, answer) = match method {
        _ if header("authorization") != Some(ACCOUNT) => (401, vec![]),
        "PROPFIND" if path.ends_with('/') && files.contains_key(path) => {
            (207, listing(&files, path).into_bytes())
        }
        "GET" if files.contains_key(path) => (200, files[path].clone()),
        "PUT" if files.contains_key(parent) => {
            files.insert(path.into(), body);
            (201, vec![])
        }
        "MKCOL" if files.contains_key(path) => (405, vec![]),
        "MKCOL" if files.contains_key(parent) => {
            files.insert(path.into(), vec![]);
            (201, vec![])
        }
        "DELETE" if files.remove(path).is_some() => (204, vec![]),
        "PUT" | "MKCOL" => (409, vec![]),
        _ => (404, vec![]),
    };
    let head = format!(
        "HTTP/1.1 {status} Whatever\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        answer.len()
    );
    let _ = (&stream).write_all(&[head.as_bytes(), &answer].concat());
}

fn listing(files: &BTreeMap<String, Vec<u8>>, folder: &str) -> String {
    let is_in = |path: &&String| {
        let name = path.strip_prefix(folder);
        name.is_some_and(|name| !name.trim_end_matches('/').contains('/'))
    };
    let entry = |path: &String| {
        let length: usize = files[path].iter().map(|b| *b as usize).sum();
        format!(
            "<D:response><D:href>{path}</D:href><D:propstat><D:prop>\
             <lp1:getetag>&quot;{length}&quot;</lp1:getetag></D:prop></D:propstat></D:response>\n"
        )
    };
    let entries: String = files.keys().filter(is_in).map(entry).collect();
    format!("<?xml version=\"1.0\"?>\n<D:multistatus xmlns:D=\"DAV:\">{entries}</D:multistatus>")
}

#[test]
fn files_go_to_a_server_and_back() {
    let (address, files) = server(&["/dav/"]);
    let place = WebDav::find(&format!("{address}/dav"), "me", PASSWORD).unwrap();
    assert_eq!(place.address(), format!("{address}/dav/DeepWork%20Sync/"));
    assert!(
        files
            .lock()
            .unwrap()
            .contains_key("/dav/DeepWork%20Sync/README.txt")
    );
    assert_eq!(place.list(), Ok(vec![]));

    let bytes: Vec<u8> = (0..=255).cycle().take(1_500_000).collect();
    place.write(FILE, &bytes).unwrap();
    let before = place.list().unwrap();
    assert_eq!(before[0].name, FILE);
    assert_eq!(place.read(FILE).unwrap(), bytes);
    place.write(FILE, b"other").unwrap();
    assert_ne!(place.list().unwrap(), before);

    // The next computer finds the same folder, whichever of the two it's given.
    for address in [format!("{address}/dav/"), place.address().to_string()] {
        assert_eq!(WebDav::find(&address, "me", PASSWORD).as_ref(), Ok(&place));
    }
    place.remove(FILE).unwrap();
    place.remove(FILE).unwrap();
    assert_eq!(place.list(), Ok(vec![]));
    assert!(
        place
            .read(FILE)
            .unwrap_err()
            .contains("isn't on the server")
    );
}

#[test]
fn the_address_of_a_nextcloud_is_enough() {
    let (address, _) = server(&["/remote.php/dav/files/me/"]);
    let place = WebDav::find(&address, "me", PASSWORD).unwrap();
    let folder = "/remote.php/dav/files/me/DeepWork%20Sync/";
    assert_eq!(place.address(), format!("{address}{folder}"));
}

#[test]
fn a_server_that_doesnt_work_is_explained() {
    let (address, _) = server(&["/dav/"]);
    let error = |address: &str, password| WebDav::find(address, "me", password).unwrap_err();
    assert!(error(&address, "wrong").contains("name and password"));
    assert!(error(&address, PASSWORD).contains("isn't on the server"));
    assert!(error("http://127.0.0.1:1/", PASSWORD).contains("can't be reached"));
    assert!(error("http://cloud.example.com", PASSWORD).contains("https://"));
    assert!(error("ftp://nas.local", PASSWORD).contains("https://"));
    assert!(error("https://a@nas.local/", PASSWORD).contains("address of a server"));
    assert!(error("my nas", PASSWORD).contains("address of a server"));
    assert!(error(&address, "two\nlines").contains("line breaks"));
}

/// As Nextcloud and others write it.
#[test]
fn listings_of_all_servers_are_understood() {
    let xml = format!(
        "<?xml version=\"1.0\"?>\n<d:multistatus xmlns:d=\"DAV:\">\
         <d:response><d:href>/dav/DeepWork%20Sync/</d:href></d:response>\
         <d:response>\n <d:href>\n/dav/DeepWork%20Sync/{FILE}\n</d:href><d:propstat><d:prop>\
         <d:getlastmodified>Fri, 01 Jan 2027 10:00:00 GMT</d:getlastmodified>\
         <d:getetag xmlns=\"x\">&quot;a&quot;</d:getetag></d:prop></d:propstat></d:response>\
         <response><href>https://nas/other.txt</href><getetag/></response></d:multistatus>"
    );
    let entries = super::super::webdav::files_in(&xml);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, FILE);
    assert_eq!(
        entries[0].tag,
        "Fri, 01 Jan 2027 10:00:00 GMT|&quot;a&quot;|"
    );
    assert_eq!(super::super::webdav::files_in("<html>No"), []);
}
