//! Tests for server images.

use super::*;
use crate::serve::test_support::*;

#[tokio::test]
async fn a_pasted_image_is_saved_private_and_only_an_image_type_is_taken() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new();
    let typed = |kind: &str| {
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(header::CONTENT_TYPE, kind.parse().unwrap());
        headers
    };
    let saved = chat_image(
        State(fixture.app.clone()),
        typed("image/png"),
        axum::body::Bytes::from_static(b"\x89PNG"),
    )
    .await
    .unwrap()
    .0;
    let path = Path::new(saved["path"].as_str().unwrap());
    assert!(path.starts_with(fixture.app.root.join("uploads")));
    assert_eq!(path.extension().unwrap(), "png");
    assert_eq!(std::fs::read(path).unwrap(), b"\x89PNG");
    assert_eq!(
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let refused = chat_image(
        State(fixture.app.clone()),
        typed("text/html"),
        axum::body::Bytes::from_static(b"<script>"),
    )
    .await
    .unwrap_err();
    assert_eq!(refused.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    let empty = chat_image(
        State(fixture.app.clone()),
        typed("image/png"),
        axum::body::Bytes::new(),
    )
    .await
    .unwrap_err();
    assert_eq!(empty.status, StatusCode::BAD_REQUEST);

    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    let read = |name: &str| {
        chat_image_read(
            State(fixture.app.clone()),
            Query(ImageName { name: name.into() }),
        )
    };
    let shown = read(&name).await.unwrap();
    assert_eq!(shown.headers()[header::CONTENT_TYPE], "image/png");
    // Any other name, such as a path out of uploads, is refused before a read.
    for name in ["../swarm.db", "choices.json", "x.png", "../uploads/a.png"] {
        assert_eq!(
            read(name).await.unwrap_err().status,
            StatusCode::BAD_REQUEST,
            "{name}"
        );
    }
    let gone = format!("{}.png", uuid::Uuid::now_v7());
    assert_eq!(read(&gone).await.unwrap_err().status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_named_local_image_is_read_only_inside_an_allowed_folder() {
    let fixture = Fixture::new();
    let reports = fixture.app.root.join("reports/run");
    std::fs::create_dir_all(&reports).unwrap();
    std::fs::write(reports.join("shot.png"), b"\x89PNG").unwrap();
    // The fixture's session works in the crate root, so a file outside it uses the temp folder.
    let outside = std::env::temp_dir().join(format!("swarm-image-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("shot.png"), b"\x89PNG").unwrap();
    let read = |path: PathBuf| {
        chat_image_file(
            State(fixture.app.clone()),
            Query(ImagePath {
                path: path.to_string_lossy().into_owned(),
            }),
        )
    };
    let shown = read(reports.join("shot.png")).await.unwrap();
    assert_eq!(shown.headers()[header::CONTENT_TYPE], "image/png");
    let refused = read(outside.join("shot.png")).await.unwrap_err();
    std::fs::remove_dir_all(&outside).unwrap();
    assert_eq!(refused.status, StatusCode::NOT_FOUND);
}
