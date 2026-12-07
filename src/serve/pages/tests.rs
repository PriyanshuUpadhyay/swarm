use super::*;
use std::{fs, os::unix::fs::PermissionsExt};

use clap::Parser;

fn parse(args: &[&str]) -> Result<PagesArgs> {
    let cli = crate::Cli::try_parse_from(
        ["swarm", "pages"]
            .iter()
            .copied()
            .chain(args.iter().copied()),
    )?;
    let crate::cli::Command::Pages(args) = cli.command else {
        return Err("expected Pages".into());
    };
    Ok(args)
}

fn temporary() -> PathBuf {
    let root = std::env::temp_dir().join(format!("swarm-pages-cli-{}", uuid::Uuid::now_v7()));
    fs::create_dir(&root).unwrap();
    root
}

#[test]
fn pages_args_accept_only_the_declared_forms() {
    assert!(parse(&[]).unwrap().command.is_none());
    assert_eq!(parse(&["stop"]).unwrap().command, Some(PagesCommand::Stop));
    assert!(parse(&["--foreground"]).unwrap().foreground);
    assert_eq!(
        parse(&["--foreground", "--port", "9200"]).unwrap().port,
        Some(9200)
    );
    let id = uuid::Uuid::new_v4().to_string();
    let args = parse(&["--foreground", "--id", &id, "--port", "9200"]).unwrap();
    assert_eq!((args.ids, args.port), (vec![id], Some(9200)));
    assert_eq!(
        parse(&["publish", "report"]).unwrap().command,
        Some(PagesCommand::Publish {
            folder: "report".into(),
            slug: None
        })
    );
    assert_eq!(
        parse(&["publish", "report", "--slug", "my-page"])
            .unwrap()
            .command,
        Some(PagesCommand::Publish {
            folder: "report".into(),
            slug: Some("my-page".into())
        })
    );
    assert!(parse(&["stop", "extra"]).is_err());
    assert!(parse(&["--foreground", "--port", "0"]).is_err());
}

#[test]
fn pages_default_slug_uses_the_folder_name() {
    assert_eq!(
        default_slug(Path::new("/tmp/ My REPORT_2! ")),
        "my-report-2"
    );
    assert_eq!(default_slug(Path::new("/tmp/Hello  World")), "hello--world");
    assert_eq!(default_slug(Path::new("/tmp/!!!")), "");
}

#[test]
fn pages_record_round_trips_and_is_private() {
    let root = temporary();
    let record = root.join("pages-url");
    write_record(&record, "http://127.0.0.1:4748/", 42).unwrap();
    assert_eq!(
        read_record(&record),
        Some(("http://127.0.0.1:4748/".into(), 42))
    );
    assert_eq!(
        fs::metadata(&record).unwrap().permissions().mode() & 0o777,
        0o600
    );
    fs::set_permissions(&record, fs::Permissions::from_mode(0o644)).unwrap();
    write_record(&record, "http://127.0.0.1:9200/", 43).unwrap();
    assert_eq!(
        read_record(&record),
        Some(("http://127.0.0.1:9200/".into(), 43))
    );
    assert_eq!(
        fs::metadata(&record).unwrap().permissions().mode() & 0o777,
        0o600
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn pages_record_refuses_remote_urls_and_unsafe_pids() {
    let root = temporary();
    let record = root.join("pages-url");
    for invalid in [
        "http://evil.test:4748/\n42\n",
        "http://127.0.0.1:4748/#token=ab\n42\n",
        "http://127.0.0.1:0/\n42\n",
        "http://127.0.0.1:4748/\n-1\n",
        "http://127.0.0.1:4748/\n0\n",
        "http://127.0.0.1:4748/\n1\n",
        "http://127.0.0.1:4748/\n",
        "broken",
    ] {
        fs::write(&record, invalid).unwrap();
        assert_eq!(read_record(&record), None, "{invalid:?}");
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn pages_publish_output_has_the_url_first_and_optional_commit_last() {
    let expected =
        "http://127.0.0.1:9200/2026-10-21-report/\nhash sha256:abcd\nsource /tmp/report\n";
    assert_eq!(
        publish_lines(
            "http://127.0.0.1:9200/",
            "2026-10-21-report",
            "abcd",
            Path::new("/tmp/report"),
            None
        ),
        expected
    );
    assert_eq!(
        publish_lines(
            "http://127.0.0.1:9200/",
            "2026-10-21-report",
            "abcd",
            Path::new("/tmp/report"),
            Some("commit 123abcd+dirty")
        ),
        format!("{expected}commit 123abcd+dirty\n")
    );
}

#[test]
fn pages_commit_line_marks_any_porcelain_change() {
    assert_eq!(commit_line("123abcd\n", ""), Some("commit 123abcd".into()));
    assert_eq!(
        commit_line("123abcd\n", "?? report/\n"),
        Some("commit 123abcd+dirty".into())
    );
    assert_eq!(
        commit_line("123abcd\n", " M index.html\n"),
        Some("commit 123abcd+dirty".into())
    );
    assert_eq!(commit_line("", ""), None);
    assert_eq!(commit_line("unexpected\noutput", ""), None);
}
