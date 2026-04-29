use std::{
    collections::{HashMap, HashSet},
    hash::Hash,
    iter::{once, repeat},
};

use proc_macro::TokenStream as Pm1TokenStream;
use proc_macro2::{Span, TokenStream as Pm2TokenStream};
use quote::quote;
use serde_derive::Deserialize;
use syn::{Ident, spanned::Spanned};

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

struct SourceValue<T> {
    value: T,
    span: Span,
}

struct LoadConfig {
    text: SourceValue<String>,
}

fn load_mime_info(
    load_config: LoadConfig,
) -> Result<HashMap<String, HashSet<MimeInfo>>, syn::Error> {
    let mut result: HashMap<String, HashSet<MimeInfo>> = HashMap::new();

    let mut reader = csv::Reader::from_reader(load_config.text.value.as_bytes());
    for mime_def in reader.deserialize::<MimeDefinitionCsv>() {
        let mime_def = mime_def.map_err(|e| syn::Error::new(load_config.text.span, e))?;

        let mut mime_info = MimeInfo {
            sub: mime_def.sub,
            extensions: mime_def
                .extensions
                .split(' ')
                .map(ToString::to_string)
                .collect(),
        };

        match result.get_mut(&mime_def.top) {
            Some(mime_set) => {
                if let Some(old_info) = mime_set.get(&mime_info) {
                    mime_info.extensions.extend(old_info.extensions.clone());
                }
                mime_set.insert(mime_info);
            }
            None => {
                let mime_set = HashSet::from_iter(once(mime_info));
                result.insert(mime_def.top, mime_set);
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

fn generate_mime_ext_impl(input: Pm2TokenStream) -> Result<Pm2TokenStream, syn::Error> {
    let input_span = input.span();

    let mimes = load_mime_info(LoadConfig {
        text: SourceValue {
            value: syn::parse2::<syn::LitStr>(input).unwrap().value(),
            span: input_span,
        },
    })?;

    if mimes.is_empty() {
        return Err(syn::Error::new(Span::call_site(), "No mime types provided"));
    }

    // read
    let top_idents = mimes
        .keys()
        .map(|k| mime_top_to_ident_str(k))
        .try_fold(Vec::new(), |mut p, c| -> Result<Vec<Ident>, &str> {
            p.push(to_ident(&c?));
            Ok(p)
        })
        .map_err(|e| syn::Error::new(input_span, e))?;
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
        .map(|m| -> Result<Pm2TokenStream, &str> {
            let ext = m.ext;
            let top_ident = to_ident(&mime_top_to_ident_str(m.top)?);
            let sub_ident = to_ident(&mime_sub_to_ident_str(m.sub)?);

            Ok(quote! {(#ext,MimeType::#top_ident(#top_ident::#sub_ident))})
        })
        .try_fold(
            Vec::new(),
            |mut p, v| -> Result<Vec<Pm2TokenStream>, &str> {
                p.push(v?);
                Ok(p)
            },
        )
        .map_err(|e| syn::Error::new(Span::call_site(), e))?;

    let ext_count = ext_to_mime_mapping.len();

    let per_top =
        mimes.iter().map(
            |(top, mime_infos)| match single_top_mime_to_tokens(top, mime_infos) {
                Ok(v) => v,
                Err(e) => syn::Error::new(Span::call_site(), e).into_compile_error(),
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
        enum MimeType {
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

fn mime_top_to_ident_str(top: &str) -> Result<String, &'static str> {
    let mut chars = top.chars();
    let ident = format!(
        "{}{}",
        chars
            .next()
            .ok_or("Empty string")?
            .to_uppercase()
            .next()
            .ok_or("Char cannot be lowercased")?,
        chars
            .map(|c| c.to_lowercase().next().ok_or("Char cannot be lowercased"))
            .try_fold(String::with_capacity(top.len() - 1), |mut prev, el| {
                prev.push(el?);
                Ok(prev)
            })?
    );
    Ok(ident)
}

fn mime_sub_to_ident_str(sub: &str) -> Result<String, &'static str> {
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
        .map(mime_top_to_ident_str)
        .try_fold(initial_str, |mut p, part| {
            p.push_str(&part?);
            Ok(p)
        })?;

    return Ok(string);
}

fn single_top_mime_to_tokens(
    top_str: &str,
    mimes: &HashSet<MimeInfo>,
) -> Result<Pm2TokenStream, &'static str> {
    let ident = to_ident(&mime_top_to_ident_str(top_str)?);

    let sub_count = mimes.len();

    let sub_to_ext_const_ident = {
        let mut string = top_str.to_uppercase();
        string.push_str("_EXT");
        to_ident(&string)
    };
    let sub_to_str_const_ident = {
        let mut string = top_str.to_uppercase();
        string.push_str("_STR");
        to_ident(&string)
    };
    let sub_from_str_const_ident = {
        let mut string = top_str.to_uppercase();
        string.push_str("_SUB");
        to_ident(&string)
    };

    let sub_strs = mimes.iter().map(|m| m.sub.as_str());

    let sub_idents = sub_strs
        .clone()
        .map(|v| mime_sub_to_ident_str(v))
        .try_fold(Vec::new(), |mut p, v| {
            p.push(to_ident(&v?));
            Ok(p)
        })?;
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
        let sub_ident = match mime_sub_to_ident_str(m) {
            Ok(v) => to_ident(&v),
            Err(e) => return syn::Error::new(Span::call_site(), e).into_compile_error(),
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
