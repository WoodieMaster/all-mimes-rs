use std::{
    collections::{HashMap, HashSet},
    fmt::Display,
    hash::Hash,
    io::Read,
    iter::{once, repeat},
    path::{Path, PathBuf},
};

use proc_macro::TokenStream as Pm1TokenStream;
use proc_macro2::{Span, TokenStream as Pm2TokenStream};
use quote::quote;
use serde_derive::Deserialize;
use syn::{Ident, LitStr, Token, parenthesized, parse::ParseBuffer, spanned::Spanned};

#[derive(Debug, Deserialize)]
struct MimeDefinitionCsv {
    top: String,
    sub: String,
    extensions: String,
}

#[derive(Debug)]
struct MimeInfo {
    sub: String,
    extensions: HashSet<String>,
}

impl Hash for MimeInfo {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.sub.hash(state);
    }
}

impl PartialEq for MimeInfo {
    fn eq(&self, other: &Self) -> bool {
        self.sub == other.sub
    }
}

impl Eq for MimeInfo {}

#[proc_macro]
pub fn generate_mime_ext(input: Pm1TokenStream) -> Pm1TokenStream {
    generate_mime_ext_impl(input.into())
        .unwrap_or_else(|e| e.into_compile_error())
        .into()
}

#[derive(Debug)]
enum ContentType {
    Csv,
}

#[derive(Debug)]
enum ContentSource {
    File(PathBuf, ContentType),
    Inline(String, ContentType),
}

#[derive(Debug)]
struct LoadConfig {
    sources: Vec<ContentSource>,
}

fn transform_csv_reader<R: Read>(
    reader: csv::Reader<R>,
) -> impl Iterator<Item = syn::Result<(String, MimeInfo)>> {
    reader
        .into_deserialize::<MimeDefinitionCsv>()
        .into_iter()
        .map(|mime_def| {
            let mime_def = mime_def.map_err(|e| err(e))?;
            Ok((
                mime_def.top,
                MimeInfo {
                    sub: mime_def.sub,
                    extensions: mime_def
                        .extensions
                        .split(' ')
                        .map(ToString::to_string)
                        .collect(),
                },
            ))
        })
}

fn load_from_file(
    file_path: &Path,
    content_type: ContentType,
) -> syn::Result<impl Iterator<Item = syn::Result<(String, MimeInfo)>>> {
    let base_path = proc_macro::Span::call_site()
        .local_file()
        .ok_or_else(|| err("Loading from file not supported here (macro must be in a file)"))?;
    let base_path = base_path.parent().unwrap();

    dbg!(&base_path);

    match content_type {
        ContentType::Csv => {
            let reader = csv::Reader::from_path(base_path.join(file_path)).map_err(|e| err(e))?;

            Ok(transform_csv_reader(reader))
        }
    }
}

fn load_inline(
    value: &str,
    content_type: ContentType,
) -> impl Iterator<Item = syn::Result<(String, MimeInfo)>> {
    match content_type {
        ContentType::Csv => transform_csv_reader(csv::Reader::from_reader(value.as_bytes())),
    }
}

fn load_mime_info(
    load_config: LoadConfig,
) -> Result<HashMap<String, HashSet<MimeInfo>>, syn::Error> {
    let mut result: HashMap<String, HashSet<MimeInfo>> = HashMap::new();

    for source in load_config.sources {
        let generator: Box<dyn Iterator<Item = _>> = match source {
            ContentSource::File(ref path_buf, content_type) => {
                Box::new(load_from_file(path_buf, content_type)?)
            }
            ContentSource::Inline(ref content, content_type) => {
                Box::new(load_inline(content, content_type))
            }
        };

        for mime_info in generator {
            let (top, mut mime_info) = mime_info?;
            let top = top.to_lowercase();
            mime_info.sub = sanitize_sub(&mime_info.sub);

            match result.get_mut(&top) {
                Some(mime_set) => {
                    if let Some(old_info) = mime_set.get(&mime_info) {
                        mime_info.extensions.extend(old_info.extensions.clone());
                    }
                    mime_set.insert(mime_info);
                }
                None => {
                    let mime_set = HashSet::from_iter(once(mime_info));
                    result.insert(top, mime_set);
                }
            }
        }
    }
    return Ok(result);
}

struct ExtMapping<'a> {
    top: &'a str,
    sub: &'a str,
    ext: &'a str,
}

fn parse_input_to_load_config(input: Pm2TokenStream) -> syn::Result<LoadConfig> {
    let sources = syn::parse::Parser::parse2(
        |v: &ParseBuffer<'_>| {
            v.parse_terminated(
                |single_source_input| {
                    let source_type = single_source_input.parse::<Ident>()?.to_string();
                    let arg;
                    parenthesized!(arg in single_source_input);

                    let content = arg.parse::<LitStr>()?.value();

                    let source = match source_type.as_str() {
                        "file" => {
                            let content_type = match content.rsplit_once('.') {
                                Some((_, "csv")) => ContentType::Csv,
                                _ => {
                                    return Err(err_span("Unknown file extension", arg.span()));
                                }
                            };

                            ContentSource::File(content.into(), content_type)
                        }
                        "csv" => ContentSource::Inline(content, ContentType::Csv),
                        _ => {
                            return Err(err_span(
                                format!("Invalid source type {source_type}"),
                                single_source_input.span(),
                            ));
                        }
                    };
                    Ok(source)
                },
                Token![,],
            )
        },
        input,
    )?;

    return Ok(dbg!(LoadConfig {
        sources: sources.into_iter().collect()
    }));
}

fn generate_mime_ext_impl(input: Pm2TokenStream) -> Result<Pm2TokenStream, syn::Error> {
    let input_span = input.span();

    let load_config = parse_input_to_load_config(input)?;
    let mimes = load_mime_info(load_config)?;

    if mimes.is_empty() {
        return Err(err_span("No mime types provided", input_span));
    }

    // read
    let top_idents = mimes
        .keys()
        .map(|k| to_pascal_case(k))
        .try_fold(Vec::new(), |mut p, c| -> Option<Vec<Ident>> {
            p.push(to_ident(&c?));
            Some(p)
        })
        .ok_or_else(|| err_span("Could not convert mime to ident", input_span))?;
    let top_names = mimes.keys().collect::<Vec<_>>();

    let ext_with_mime = mimes
        .iter()
        .flat_map(|(top, mime_infos)| {
            repeat(top).zip(
                mime_infos
                    .iter()
                    .flat_map(|mime_info| repeat(&mime_info.sub).zip(mime_info.extensions.iter())),
            )
        })
        .map(|(top, (sub, ext))| ExtMapping { top, sub, ext });

    let mut ext_to_mime_mapping = ext_with_mime.collect::<Vec<ExtMapping>>();
    ext_to_mime_mapping.sort_by_key(|m| m.ext);

    let ext_to_mime_mapping = ext_to_mime_mapping
        .iter()
        .map(|m| -> Option<Pm2TokenStream> {
            let ext = m.ext;
            let top_ident = to_ident(&to_pascal_case(m.top)?);
            let sub_ident = to_ident(&to_pascal_case(m.sub)?);

            Some(quote! {(#ext,MimeType::#top_ident(#top_ident::#sub_ident))})
        })
        .try_fold(Vec::new(), |mut p, v| -> Option<Vec<Pm2TokenStream>> {
            p.push(v?);
            Some(p)
        })
        .ok_or_else(|| err("Could not convert mime to ident"))?;

    let ext_count = ext_to_mime_mapping.len();

    let per_top =
        mimes.iter().map(
            |(top, mime_infos)| match single_top_mime_to_tokens(top, mime_infos) {
                Ok(v) => v,
                Err(e) => err_span(e, input_span).into_compile_error(),
            },
        );

    let result = quote! {
        const EXT_TO_MIME: [(&'static str, MimeType); #ext_count] =
            [#(#ext_to_mime_mapping),*];

        #[derive(
            ::core::clone::Clone,
            ::core::marker::Copy,
            ::core::fmt::Debug,
            ::core::cmp::PartialEq,
            ::core::cmp::Eq,
            ::core::cmp::PartialOrd,
            ::core::cmp::Ord,
            ::core::hash::Hash,
        )]
        pub enum MimeType {
            #(#top_idents(#top_idents)),*
        }

        impl MimeType {
            pub fn from_mime_str(name: &str) -> Option<Self> {
                let (top, sub) = name.split_once('/')?;

                match top {
                    #(#top_names => Some(Self::#top_idents(#top_idents::from_sub_str(sub)?)),)*
                    _ => None,
                }
            }

            pub fn top_str(self) -> &'static str {
                match self {
                    #(Self::#top_idents(_) => #top_names),*
                }
            }

            pub fn to_extension(self) -> Option<&'static str> {
                match self {
                    #(Self::#top_idents(v) => v.to_extension()),*
                }
            }

            pub fn from_extension(ext: &str) -> Option<MimeType> {
                let idx = EXT_TO_MIME.binary_search_by(|e| e.0.cmp(ext)).ok()?;
                Some(EXT_TO_MIME[idx].1)
            }

            pub fn to_mime_string(self) -> MimeString {
                match self {
                    #(Self::#top_idents(v) => v.to_mime_string()),*
                }
            }
        }

        impl ::std::fmt::Display for MimeType {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                match *self {
                    #(Self::#top_idents(top) => top.to_mime_string().fmt(f)),*
                }
            }
        }

        #[derive(::core::clone::Clone, ::core::fmt::Debug, ::core::cmp::PartialEq, ::core::cmp::Eq)]
        pub struct MimeString {
            pub top: &'static str,
            pub sub: &'static str,
        }

        impl ::std::fmt::Display for MimeString {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.top)?;
                ::std::fmt::Write::write_char(f, '/')?;
                return f.write_str(self.sub);
            }
        }

        #(#per_top)*
    };

    return Ok(result);
}

fn to_ident(string: &str) -> Ident {
    return Ident::new(string, Span::call_site());
}

fn capitalize_str(top: &str) -> Option<String> {
    let mut chars = top.chars();
    let ident = format!(
        "{}{}",
        chars.next()?.to_uppercase().next()?,
        chars.collect::<String>()
    );
    Some(ident)
}

fn to_pascal_case(sub: &str) -> Option<String> {
    let initial_str = if !sub.chars().next().unwrap().is_alphabetic() {
        let mut s = String::with_capacity(sub.len() + 1);
        s.push('_');
        s
    } else {
        String::with_capacity(sub.len())
    };

    let string = sub
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(capitalize_str)
        .try_fold(initial_str, |mut p, part| {
            p.push_str(&part?);
            Some(p)
        })?;

    return Some(string);
}

fn to_screaming_snake_case(sub: &str) -> Option<String> {
    let mut string = if !sub.chars().next().unwrap().is_alphabetic() {
        // in case of numbers
        let mut s = String::with_capacity(sub.len() + 1);
        s.push('_');
        s
    } else {
        String::with_capacity(sub.len())
    };

    string.push_str(
        &sub.split(|c: char| !c.is_alphanumeric())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_uppercase())
            .reduce(|mut p, part| {
                p.push('_');
                p.push_str(&part);
                p
            })?,
    );

    return Some(string);
}

fn err(msg: impl Display) -> syn::Error {
    return syn::Error::new(Span::call_site(), msg);
}

fn err_span(msg: impl Display, span: Span) -> syn::Error {
    return syn::Error::new(span, msg);
}

fn single_top_mime_to_tokens(
    top_str: &str,
    mimes: &HashSet<MimeInfo>,
) -> syn::Result<Pm2TokenStream> {
    let ident = to_ident(
        &to_pascal_case(top_str).ok_or_else(|| err("Could not convert top to identifier"))?,
    );

    let top_const_ident_str =
        to_screaming_snake_case(top_str).ok_or_else(|| err("Could not convert to ident"))?;

    let sub_count = mimes.len();

    let sub_to_ext_const_ident = {
        let mut string = top_const_ident_str.clone();
        string.push_str("_EXT");
        to_ident(&string)
    };
    let sub_to_str_const_ident = {
        let mut string = top_const_ident_str.clone();
        string.push_str("_STR");
        to_ident(&string)
    };
    let sub_from_str_const_ident = {
        let mut string = top_const_ident_str;
        string.push_str("_SUB");
        to_ident(&string)
    };

    let sub_strs = mimes.iter().map(|m| m.sub.as_str());

    let sub_idents = sub_strs
        .clone()
        .map(|v| to_pascal_case(v))
        .try_fold(Vec::new(), |mut p, v| {
            p.push(to_ident(&v?));
            Some(p)
        })
        .ok_or_else(|| err("Could not convert sub to identifier"))?;
    let sub_idx = 0..(sub_count as isize);

    let sub_main_ext = mimes
        .iter()
        .map(|m| m.extensions.iter().next().map(|v| v.as_str()).unwrap_or(""));

    let sub_strs_sorted = {
        let mut v: Vec<&str> = sub_strs.clone().collect();
        v.sort();
        v
    };

    let str_to_sub_mapper = sub_strs_sorted.iter().map(|m| {
        let string = m;
        let sub_ident = match to_pascal_case(m) {
            Some(v) => to_ident(&v),
            None => return err("Could not convert to identifier").into_compile_error(),
        };
        quote! {
            (#string, #ident::#sub_ident)
        }
    });

    let result = quote! {
        const #sub_to_ext_const_ident: [&'static str; #sub_count] = [#(#sub_main_ext),*];
        const #sub_to_str_const_ident: [&'static str; #sub_count] = [#(#sub_strs),*];
        const #sub_from_str_const_ident: [(&'static str, #ident); #sub_count] = [#(#str_to_sub_mapper),*];

        #[derive(
            ::core::clone::Clone,
            ::core::marker::Copy,
            ::core::fmt::Debug,
            ::core::cmp::PartialEq,
            ::core::cmp::Eq,
            ::core::cmp::PartialOrd,
            ::core::cmp::Ord,
            ::core::hash::Hash,
        )]
        pub enum #ident {
            #(#sub_idents = #sub_idx),*
        }

        impl #ident {
            pub fn to_mime_string(self) -> MimeString {
                return MimeString {
                    top: #top_str,
                    sub: self.to_sub_str(),
                };
            }

            pub fn to_extension(self) -> Option<&'static str> {
                let ext = #sub_to_ext_const_ident[self as usize];
                if ext.is_empty() {
                    return None;
                }
                return Some(ext);
            }

            pub fn to_sub_str(self) -> &'static str {
                return #sub_to_str_const_ident[self as usize];
            }

            pub fn from_sub_str(sub: &str) -> Option<Self> {
                let idx = #sub_from_str_const_ident.binary_search_by(|e| e.0.cmp(sub)).ok()?;
                Some(#sub_from_str_const_ident[idx].1)
            }
        }

        impl ::std::fmt::Display for #ident {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                return self.to_mime_string().fmt(f);
            }
        }
    };

    Ok(result)
}

fn sanitize_sub(s: &str) -> String {
    s.trim_end_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase()
}
