//! Runs against the disposable server in tests/sshd. Started by ./test.sh.

use std::path::PathBuf;

use cssh_gateway::{
    forward, remote, software,
    ssh::{Conn, Target},
    tools, trash,
};
use cssh_protocol::{Auth, Failure, Login, Reply, ServiceAction, Trusted};

fn var(name: &str) -> String {
    std::env::var(name).expect("run ./test.sh")
}

fn login(user: &str, password: &str) -> Login {
    Login {
        host: "127.0.0.1".into(),
        port: var("CSSH_TEST_PORT").parse().unwrap(),
        user: user.into(),
        auth: Auth::Password(password.into()),
    }
}

/// `name` keeps the known_hosts files of parallel tests apart.
fn target(name: &str, password: &str, trust: Vec<Trusted>) -> Target {
    let known_hosts: PathBuf =
        std::env::temp_dir().join(format!("cssh-{}-{name}", std::process::id()));
    Target {
        route: vec![login("tester", password)],
        trust,
        known_hosts,
    }
}

/// Approves each new host in turn, as the user would.
async fn open(name: &str, route: Vec<Login>) -> (Conn, Vec<Trusted>) {
    let mut trust = Vec::new();
    loop {
        let t = Target {
            route: route.clone(),
            ..target(name, "", trust.clone())
        };
        match Conn::open(t).await {
            Ok(conn) => return (conn, trust),
            Err(Failure::UnknownHost(host)) if !trust.contains(&host) => trust.push(host),
            Err(e) => panic!("{e:?}"),
        }
    }
}

async fn fingerprint(name: &str) -> Vec<Trusted> {
    match Conn::open(target(name, "tester", vec![])).await.err() {
        Some(Failure::UnknownHost(host)) => vec![host],
        other => panic!("expected an unknown host, got {other:?}"),
    }
}

async fn connect(name: &str) -> Conn {
    open(name, vec![login("tester", "tester")]).await.0
}

#[tokio::test]
#[ignore = "needs the test server"]
async fn host_keys_are_enforced() {
    connect("keys").await;
    // Now recorded, so no approval is needed.
    Conn::open(target("keys", "tester", vec![])).await.unwrap();

    // A different recorded key, of the same or another type, is a hard stop
    // even if the user has "approved" the new fingerprint.
    let approved = fingerprint("keys-fresh").await;
    let t = target("keys", "tester", approved);
    for key in [
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJdD7y3aLq454yWBdwLWbieU1ebz9/cu7/QEXn9OIeZJ",
        "ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBHwf2HMM5TRXvo2SQJjsNkiDD5KqiiNjrGVv3UUh+mMT5RHxiRtOnlqvjhQtBq0VpmpCV/PwUdhOig4vkbqAcEc=",
    ] {
        std::fs::write(
            &t.known_hosts,
            format!("[127.0.0.1]:{} {key}\n", t.route[0].port),
        )
        .unwrap();
        let again = target("keys", "tester", t.trust.clone());
        let failure = Conn::open(again).await.err();
        assert!(
            matches!(failure, Some(Failure::HostKeyChanged(_))),
            "{failure:?}"
        );
    }
}

#[tokio::test]
#[ignore = "needs the test server"]
async fn wrong_password_is_rejected() {
    let trust = fingerprint("pw").await;
    let failure = Conn::open(target("pw", "wrong", trust)).await.err();
    assert!(matches!(failure, Some(Failure::Message(_))), "{failure:?}");
}

#[tokio::test]
#[ignore = "needs the test server"]
async fn files() {
    let c = connect("files").await;
    let dir = format!("{}/it's a $(test)", c.home);
    c.sftp.create_dir(dir.as_str()).await.unwrap();
    let file = format!("{dir}/notes.txt");
    let Reply::Saved { mtime } = remote::write_file(&c, &file, "héllo\n", None)
        .await
        .unwrap()
    else {
        panic!()
    };
    let Reply::File { content, .. } = remote::read_file(&c, &file).await.unwrap() else {
        panic!()
    };
    assert_eq!(content, "héllo\n");

    let stale = remote::write_file(&c, &file, "x", mtime.map(|m| m - 5)).await;
    assert_eq!(stale.err(), Some(Failure::Conflict));

    // Deleting a link to a folder must leave the folder alone.
    let link = format!("{}/link", c.home);
    c.exec(&format!(
        "ln -s {} {}",
        cssh_gateway::ssh::quote(&dir),
        cssh_gateway::ssh::quote(&link)
    ))
    .await
    .unwrap();
    let Reply::Dir { entries, .. } = remote::list_dir(&c, &c.home).await.unwrap() else {
        panic!()
    };
    assert!(
        entries
            .iter()
            .any(|e| e.name == "link" && e.is_link && e.is_dir)
    );
    remote::delete(&c, &link).await.unwrap();
    remote::read_file(&c, &file).await.unwrap();

    remote::delete(&c, &dir).await.unwrap();
    assert!(remote::list_dir(&c, &dir).await.is_err());
    assert!(remote::delete(&c, "/").await.is_err());
    assert!(remote::delete(&c, "/..//.").await.is_err());
}

#[tokio::test]
#[ignore = "needs the test server"]
async fn system() {
    let c = connect("system").await;
    let (_, os) = remote::describe(&c).await.unwrap();
    assert!(os.contains("Alpine"), "{os}");
    let Reply::Stats(s) = remote::stats(&c).await.unwrap() else {
        panic!()
    };
    assert!(
        s.cpu_total > 0 && s.mem_total_kb > 0 && s.disk_total_kb > 0,
        "{s:?}"
    );
    let Reply::Processes(p) = remote::processes(&c).await.unwrap() else {
        panic!()
    };
    assert!(p.iter().any(|p| p.command.contains("sshd")), "{p:?}");
    // Alpine has no systemd: the user should get a sentence, not a crash.
    let failure = remote::services(&c).await.err();
    assert!(
        matches!(&failure, Some(Failure::Message(m)) if m.contains("systemd")),
        "{failure:?}"
    );
}

#[tokio::test]
#[ignore = "needs the test server"]
async fn key_file_and_agent() {
    let trust = fingerprint("key").await;
    let path = std::env::var("CSSH_TEST_KEY").expect("run ./test.sh");
    for auth in [
        Auth::Key {
            path,
            passphrase: None,
        },
        Auth::Agent,
    ] {
        let how = format!("{auth:?}");
        let mut t = target("key", "", trust.clone());
        t.route[0].auth = auth;
        assert_eq!(Conn::open(t).await.err(), None, "{how}");
    }
}

/// "inner" is a name only the jump host can resolve.
fn inner(user: &str) -> Login {
    Login {
        host: "inner".into(),
        port: 22,
        ..login(user, user)
    }
}

#[tokio::test]
#[ignore = "needs the test server"]
async fn jump_host() {
    let route = vec![login("tester", "tester"), inner("tester")];
    let (c, trust) = open("jump", route.clone()).await;
    assert!(remote::describe(&c).await.unwrap().1.contains("Ubuntu"));
    // Both machines had to be approved, each under its own name.
    assert_eq!(trust.len(), 2);
    assert_eq!(trust[1].host, "inner");

    // The jump host's approval must not vouch for the machine behind it.
    let swapped = vec![
        trust[0].clone(),
        Trusted {
            host: "inner".into(),
            ..trust[0].clone()
        },
    ];
    let t = Target {
        route: route.clone(),
        ..target("jump-swap", "", swapped)
    };
    assert!(
        matches!(Conn::open(t).await.err(), Some(Failure::UnknownHost(h)) if h.host == "inner")
    );

    let mut wrong = route;
    wrong[1].host = "nowhere".into();
    let failure = Conn::open(Target {
        route: wrong,
        ..target("jump", "", vec![])
    })
    .await
    .err();
    assert!(
        matches!(&failure, Some(Failure::Message(m)) if m.starts_with("nowhere:")),
        "{failure:?}"
    );
}

#[tokio::test]
#[ignore = "needs the test server"]
async fn systemd_services() {
    let state = async |c: &Conn| match remote::services(c).await.unwrap() {
        Reply::Services(list) => {
            assert!(
                list.iter().all(|s| s.name != "connman.service"),
                "lists missing units"
            );
            list.into_iter()
                .find(|s| s.name == "cron.service")
                .map(|s| s.active)
        }
        other => panic!("{other:?}"),
    };
    let (c, _) = open("systemd", vec![login("tester", "tester"), inner("tester")]).await;
    assert_eq!(state(&c).await.as_deref(), Some("active"));
    remote::service(&c, "cron.service", ServiceAction::Stop)
        .await
        .unwrap();
    assert_ne!(state(&c).await.as_deref(), Some("active"));
    remote::service(&c, "cron.service", ServiceAction::Start)
        .await
        .unwrap();
    remote::service(&c, "cron.service", ServiceAction::Restart)
        .await
        .unwrap();
    assert_eq!(state(&c).await.as_deref(), Some("active"));
    let Reply::Logs(logs) = remote::service_logs(&c, "cron.service").await.unwrap() else {
        panic!()
    };
    assert!(logs.contains("cron"), "{logs}");
    assert!(
        remote::service(&c, "nope.service", ServiceAction::Start)
            .await
            .is_err()
    );

    assert!(
        remote::service(&c, "rescue.service", ServiceAction::Start)
            .await
            .is_err()
    );

    // Without sudo rights: an explanation, not a hang waiting for a password.
    let (c, _) = open(
        "systemd-plain",
        vec![login("tester", "tester"), inner("plain")],
    )
    .await;
    let failure = remote::service(&c, "cron.service", ServiceAction::Restart)
        .await
        .err();
    assert!(
        matches!(&failure, Some(Failure::Message(m)) if m.contains("sudo")),
        "{failure:?}"
    );
}

#[tokio::test]
#[ignore = "needs the test server"]
async fn copy_and_move() {
    let c = connect("paste").await;
    let root = format!("{}/paste it's", c.home);
    let sh = async |script: &str| {
        let out = c
            .exec(&format!(
                "cd {} && {script}",
                cssh_gateway::ssh::quote(&root)
            ))
            .await
            .unwrap();
        assert_eq!(out.code, 0, "{}", out.stderr);
        out.stdout
    };
    c.sftp.create_dir(root.as_str()).await.unwrap();
    sh("mkdir -p src/deep dst; echo one > src/a.txt; chmod 640 src/a.txt; echo x > -n; echo old > dst/a.txt; ln -s src link").await;
    let at = |p: &str| format!("{root}/{p}");
    let dst = at("dst");

    // A taken name changes nothing at all until the user decides.
    let both = [at("-n"), at("src/a.txt")];
    let clash = remote::paste(&c, &both, &dst, false, false).await.err();
    assert_eq!(clash, Some(Failure::Exists(vec!["a.txt".into()])));
    assert_eq!(sh("ls dst").await, "a.txt\n");
    remote::paste(&c, &both, &dst, false, true).await.unwrap();
    assert_eq!(
        sh("cat dst/a.txt 'dst/a (copy).txt' dst/-n; stat -c %a 'dst/a (copy).txt'").await,
        "old\none\nx\n640\n"
    );

    // Next to the original it simply duplicates; links stay links.
    remote::paste(&c, &[at("src"), at("link")], &root, false, false)
        .await
        .unwrap();
    sh("test -d 'src (copy)/deep' && test -L 'link (copy)'").await;

    remote::paste(&c, &[at("src")], &dst, true, false)
        .await
        .unwrap();
    sh("test ! -e src && test -f dst/src/a.txt").await;
    // Moving to where it already is does nothing.
    remote::paste(&c, &[at("dst/src")], &dst, true, false)
        .await
        .unwrap();
    sh("test -f dst/src/a.txt").await;

    for cut in [true, false] {
        let inside = remote::paste(&c, std::slice::from_ref(&dst), &at("dst/src"), cut, true)
            .await
            .err();
        assert!(
            matches!(&inside, Some(Failure::Message(m)) if m.contains("inside itself")),
            "{inside:?}"
        );
    }
    remote::delete(&c, &root).await.unwrap();
}

#[tokio::test]
#[ignore = "needs the test server"]
async fn details_ports_and_tunnels() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (c, _) = open("web", vec![login("tester", "tester"), inner("tester")]).await;
    let Reply::Details(d) = remote::details(&c).await.unwrap() else {
        panic!()
    };
    assert!(
        d.cores > 0 && d.mem_total_kb > 0 && d.kernel.starts_with("Linux"),
        "{d:?}"
    );
    assert!(
        d.users.iter().any(|u| u.name == "tester") && d.disks.iter().any(|d| d.mount == "/"),
        "{d:?}"
    );
    let Reply::Ports(ports) = remote::ports(&c).await.unwrap() else {
        panic!()
    };
    assert!(
        ports.iter().any(|p| p.port == 22 && p.host == "localhost"),
        "{ports:?}"
    );

    let c = std::sync::Arc::new(c);
    let proxy = forward::open(&c).await.unwrap();
    // The way a browser asks, by name. Returns the server's answer.
    let connect = async |name: &str, port: u16| {
        let mut socket = tokio::net::TcpStream::connect(("127.0.0.1", proxy.port))
            .await
            .unwrap();
        socket.write_all(&[5, 1, 0]).await.unwrap();
        let mut hello = [0u8; 2];
        socket.read_exact(&mut hello).await.unwrap();
        assert_eq!(hello, [5, 0]);
        let mut request = vec![5, 1, 0, 3, name.len() as u8];
        request.extend(name.as_bytes());
        request.extend(port.to_be_bytes());
        socket.write_all(&request).await.unwrap();
        let mut answer = [0u8; 10];
        socket.read_exact(&mut answer).await.unwrap();
        (socket, answer[1])
    };
    // sshd greets first, which is enough to see that bytes come through.
    let (mut socket, code) = connect("localhost", 22).await;
    let mut hello = [0u8; 4];
    socket.read_exact(&mut hello).await.unwrap();
    assert_eq!((&hello, code), (b"SSH-", 0));
    assert_ne!(connect("localhost", 1).await.1, 0);
    assert_ne!(connect("no-such-name.invalid", 80).await.1, 0);

    // A web page cannot talk its way in.
    let mut page = tokio::net::TcpStream::connect(("127.0.0.1", proxy.port))
        .await
        .unwrap();
    page.write_all(b"GET / HTTP/1.1\r\n\r\n").await.unwrap();
    let mut rest = Vec::new();
    let _ = page.read_to_end(&mut rest).await;
    assert!(rest.is_empty());

    // Dropping it closes the port and what still runs through it.
    let port = proxy.port;
    drop(proxy);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(
        tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_err()
    );
    let _ = socket.write_all(b"x").await;
    let ended = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        socket.read_to_end(&mut rest),
    )
    .await;
    assert!(ended.is_ok(), "still open");
}

/// On Alpine and on Ubuntu, whose basic tools differ.
#[tokio::test]
#[ignore = "needs the test server"]
async fn trash_archives_and_search() {
    let outer = open("trash-a", vec![login("tester", "tester")]).await.0;
    let inner = open("trash-u", vec![login("tester", "tester"), inner("tester")])
        .await
        .0;
    for c in [outer, inner] {
        let root = format!("{}/trash it's", c.home);
        let q = cssh_gateway::ssh::quote(&root);
        let sh = async |script: &str| {
            let out = c.exec(&format!("cd {q} && {script}")).await.unwrap();
            assert_eq!(out.code, 0, "{script}: {}", out.stderr);
            out.stdout
        };
        c.sftp.create_dir(root.as_str()).await.unwrap();
        sh("mkdir -p 'my dir/deep'; echo 1 > 'my dir/deep/Ünï [x].txt'; echo 2 > -n; ln -s 'my dir' link").await;
        let at = |p: &str| format!("{root}/{p}");
        let put = async |p: &str| match trash::put(&c, &at(p)).await.unwrap() {
            Reply::Trashed { name } => name,
            other => panic!("{other:?}"),
        };
        let list = async || match trash::list(&c).await.unwrap() {
            Reply::Trash(list) => list,
            other => panic!("{other:?}"),
        };

        // Two items with one name live side by side, and return to their places.
        let first = put("-n").await;
        sh("echo 3 > -n").await;
        let second = put("-n").await;
        assert_ne!(first, second);
        let link = put("link").await;
        sh("test -d 'my dir/deep'").await;
        let dir = put("my dir").await;
        sh("test ! -e 'my dir' && test ! -e ./-n").await;
        assert!(
            list()
                .await
                .iter()
                .any(|t| t.name == dir && t.is_dir && t.path == at("my dir"))
        );
        let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_secs() as u32;
        assert!(
            list()
                .await
                .iter()
                .all(|t| t.deleted.is_some_and(|d| d.abs_diff(now) < 600))
        );
        trash::restore(&c, &second).await.unwrap();
        assert_eq!(
            trash::restore(&c, &first).await.err(),
            Some(Failure::Exists(vec![at("-n")]))
        );
        assert_eq!(sh("cat ./-n").await, "3\n");
        trash::restore(&c, &link).await.unwrap();
        trash::restore(&c, &dir).await.unwrap();
        sh("test -L link && test -f 'my dir/deep/Ünï [x].txt'").await;
        trash::delete(&c, &first).await.unwrap();
        for bad in ["..", "a/b", ""] {
            assert!(
                trash::delete(&c, bad).await.is_err() && trash::restore(&c, bad).await.is_err()
            );
        }
        // Neither the Trash itself, nor what holds it, nor another disk.
        for bad in [
            "/",
            &c.home,
            &format!("{}/.local/share/Trash/files", c.home),
            &at("gone"),
        ] {
            assert!(
                matches!(trash::put(&c, bad).await.err(), Some(Failure::Message(_))),
                "{bad}"
            );
        }
        c.exec("echo x > /dev/shm/other").await.unwrap();
        assert_eq!(
            trash::put(&c, "/dev/shm/other").await.err(),
            Some(Failure::NoTrash)
        );

        let find = async |text: &str| match tools::search(&c, &root, text).await.unwrap() {
            Reply::Found { entries, .. } => entries.into_iter().map(|e| e.name).collect::<Vec<_>>(),
            other => panic!("{other:?}"),
        };
        assert_eq!(find("[X]").await, ["my dir/deep/Ünï [x].txt"]);
        assert!(find("*").await.is_empty());

        let names = ["-n".to_owned(), "my dir".to_owned()];
        tools::compress(&c, &root, &names, "all.tar.gz")
            .await
            .unwrap();
        assert!(
            tools::compress(&c, &root, &names, "all.tar.gz")
                .await
                .is_err(),
            "must not overwrite"
        );
        for target in ["all", "all (copy)"] {
            let Reply::Made { path } = tools::extract(&c, &at("all.tar.gz")).await.unwrap() else {
                panic!()
            };
            assert_eq!(path, at(target));
        }
        assert_eq!(sh("cat 'all/my dir/deep/Ünï [x].txt'").await, "1\n");
        sh("echo no > bad.tar.gz").await;
        assert!(tools::extract(&c, &at("bad.tar.gz")).await.is_err());
        sh("test ! -e bad").await;

        tools::set_mode(&c, &at("-n"), 0o600).await.unwrap();
        let Reply::Properties(p) = tools::properties(&c, &at("-n")).await.unwrap() else {
            panic!()
        };
        assert_eq!(
            (p.mode, p.owner.as_str(), p.size, p.is_dir),
            (0o600, "tester", 2, false)
        );
        let Reply::Usage(usage) = tools::usage(&c, &root).await.unwrap() else {
            panic!()
        };
        assert!(
            usage.iter().any(|u| u.name == "-n" && !u.is_dir)
                && usage.iter().any(|u| u.name == "my dir" && u.is_dir)
        );

        put("link").await;
        trash::empty(&c).await.unwrap();
        assert!(list().await.is_empty());
        remote::delete(&c, &root).await.unwrap();
    }
}

#[tokio::test]
#[ignore = "needs the test server"]
async fn software_lists() {
    let (c, _) = open("soft", vec![login("tester", "tester"), inner("tester")]).await;
    let Reply::Software { packages, .. } = software::find(&c, "").await.unwrap() else {
        panic!()
    };
    assert!(
        packages
            .iter()
            .any(|p| p.name == "openssh-server" && p.installed.is_some())
    );
    let Reply::Software { packages, .. } = software::find(&c, "openssh-server").await.unwrap()
    else {
        panic!()
    };
    assert_eq!(packages[0].name, "openssh-server");
    assert!(packages[0].installed.is_some());
    // Search words can never become options or commands.
    software::find(&c, "--help $(touch /tmp/pwned) ;id")
        .await
        .unwrap();
    assert_ne!(c.exec("test -e /tmp/pwned").await.unwrap().code, 0);
    assert!(matches!(
        software::updates(&c).await.unwrap(),
        Reply::Updates(_)
    ));
    let failure = software::updates(&connect("soft-alpine").await).await.err();
    assert!(
        matches!(&failure, Some(Failure::Message(m)) if m.contains("Debian")),
        "{failure:?}"
    );
}
