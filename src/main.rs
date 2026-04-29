use mime_ext_macros::{self, generate_mime_ext};

generate_mime_ext!(file("temp/mimes.csv"));

fn main() {
    let mime = MimeType::Application(Application::VndLotus123);

    println!("{mime}");
    let m = MimeType::Test(Test::Mimetype);
    println!("Test mimetype: {m}");
    dbg!(mime.top_str());
    dbg!(MimeType::from_extension("avif"));
    dbg!(MimeType::from_mime_str("application/json"));
}
