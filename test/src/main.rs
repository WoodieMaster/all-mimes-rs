use all_mimes as mimes;

fn main() {
    let m = mimes::MimeType::Text(mimes::Text::Plain);
    println!("Mime: {m} -> {}", m.to_extension().unwrap_or("<none>"));
}
