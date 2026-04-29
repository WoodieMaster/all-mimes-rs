use mime_ext_macros::{self, generate_mime_ext};

generate_mime_ext!(
    r#"top,sub,extensions
application,vnd.lotus-1-2-3,123
text,vnd.in3d.3dml,3dml
video,3gpp2,3g2
image,avif,avif"#
);

fn main() {
    let mime = MimeType::Application(Application::VndLotus123);

    println!("{mime}");

    dbg!(mime.top_str());
    dbg!(MimeType::from_extension("avif"));
    dbg!(MimeType::from_mime_str("application/json"));
}
