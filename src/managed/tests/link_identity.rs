    #[test]
    fn text_edit_ids_keep_the_existing_hash_and_follow_file_links() {
        use sha2::Digest;
        let fixture =
            std::env::temp_dir().join(format!("swarm-text-identity-{}", std::process::id()));
        std::fs::create_dir_all(&fixture).unwrap();
        let file = fixture.join("settings.json");
        let alias = fixture.join("settings-link.json");
        std::fs::write(&file, "{}").unwrap();
        std::os::unix::fs::symlink(&file, &alias).unwrap();
        for kind in [Kind::JsonKey, Kind::TomlKey, Kind::JsonArrayItem] {
            let edit = Edit::new(
                Writer::HooksState,
                &file,
                kind,
                &["hooks", "Stop"],
                "group".into(),
            );
            let alias_edit = Edit::new(
                Writer::HooksState,
                &alias,
                kind,
                &["hooks", "Stop"],
                "group".into(),
            );
            let mut digest = sha2::Sha256::new();
            digest.update(
                std::fs::canonicalize(&file)
                    .unwrap()
                    .to_string_lossy()
                    .as_bytes(),
            );
            digest.update([0]);
            digest.update(wire(&kind).as_bytes());
            digest.update(b"\0hooks\0Stop");
            if kind == Kind::JsonArrayItem {
                digest.update(b"\0\"group\"");
            }
            let expected: String = digest.finalize()[..6]
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            assert_eq!(edit.id(), expected);
            assert_eq!(alias_edit.id(), expected);
        }
        std::fs::remove_dir_all(fixture).unwrap();
    }
