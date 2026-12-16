//! Assemble only the public, static part of the site. No database or account keys.
use std::{env, fs, io, path::Path};

const HTML: &str = include_str!("index.html");
const ROUTES: [&str; 5] = ["/", "/pricing", "/docs", "/download", "/account"];

fn public_only(mut template: &str) -> String {
    let mut out = String::new();
    while let Some((start, tail)) = template.split_once("<!-- service -->") {
        out.push_str(start);
        template = tail
            .split_once("<!-- /service -->")
            .expect("unclosed service section")
            .1;
    }
    out.push_str(template);
    out
}

fn page(route: &str, next: &str) -> String {
    let (head, main) = HTML.split_once("<main id=\"main\">").unwrap();
    let (_, footer) = main.split_once("</main>").unwrap();
    let marker = |path: &str| {
        let tag = if path == "/" { "div" } else { "section" };
        format!("<{tag} data-page=\"{path}\"")
    };
    let content = &main[main.find(&marker(route)).unwrap()..main.find(&marker(next)).unwrap()];
    let content = content.replacen(" hidden class=\"subpage", " class=\"subpage", 1);
    let mut result = public_only(&format!(
        "{head}<main id=\"main\">\n{content}</main>{footer}"
    ))
    .replace("<script src=\"/site.js\" type=\"module\"></script>", "")
    .replace(r#"<link rel="preload" href="/fonts/manrope.woff2" as="font" type="font/woff2" crossorigin>"#, "")
    .replace("src=\"/demo.js\" type=\"module\"", "src=\"demo.js\" defer")
    .replace("class=\"mast shell\"", "class=\"mast shell public-nav\"")
    .replace("href=\"/#workspace\"", "href=\"index.html#workspace\"")
    .replace("href=\"/\"", "href=\"index.html\"")
    .replace("href=\"/", "href=\"")
    .replace("src=\"/", "src=\"")
    .replace(
        " Enterprise customers can download a license from their account.",
        "",
    );
    for path in &ROUTES[1..4] {
        let slug = &path[1..];
        result = result.replace(
            &format!("href=\"{slug}\""),
            &format!("href=\"{slug}.html\""),
        );
    }
    if route == "/pricing" {
        result = result.replace("<h2>Enterprise</h2>", "<h2>Enterprise</h2><p>Licensed per enrolled machine. Pricing will be announced before launch.</p>");
    }
    let title = match route {
        "/pricing" => "Editions",
        "/docs" => "Documentation",
        "/download" => "Downloads",
        _ => "One workspace for your coding agents",
    };
    let title_start = result.find("<title>").unwrap();
    let title_end = result.find("</title>").unwrap();
    let url = format!("https://pilsner.app{route}");
    result.replace_range(
        title_start..title_end,
        &format!("<link rel=\"canonical\" href=\"{url}\">\n<title>Pilsner - {title}"),
    );
    for private in [
        "<form",
        "/api/",
        "account\"",
        "sales\"",
        "site.js",
        "type=\"password\"",
        "billing-mode",
        "purchase-result",
    ] {
        assert!(
            !result.contains(private),
            "unexpected service-only content in {route}: {private}"
        );
    }
    result
}

fn main() -> io::Result<()> {
    let destination = env::args_os()
        .nth(1)
        .expect("usage: pilsner-site NEW_DIRECTORY");
    let dir = Path::new(&destination);
    let pages: Vec<_> = ROUTES
        .windows(2)
        .map(|pair| (pair[0], page(pair[0], pair[1])))
        .collect();
    fs::create_dir(dir)?;
    let out = dir.join("public");
    fs::create_dir(&out)?;
    fs::create_dir(out.join("fonts"))?;
    for (route, html) in pages {
        let slug = if route == "/" { "index" } else { &route[1..] };
        fs::write(out.join(format!("{slug}.html")), html)?;
    }
    macro_rules! copy {
        ($($name:literal),+) => {$(fs::write(out.join($name), include_bytes!($name))?;)+};
    }
    copy!(
        "meadow.svg",
        "pilsner-logo.svg",
        "pilsner-icon.svg",
        "pilsner-mark.svg",
        "demo.js",
        "fonts/dm-sans.woff2",
        "fonts/manrope.woff2",
        "fonts/ibm-plex-mono.woff2"
    );
    fs::write(
        out.join("fonts/licenses.txt"),
        concat!(
            include_str!("fonts/dm-sans.txt"),
            "\n",
            include_str!("fonts/manrope.txt"),
            "\n",
            include_str!("fonts/ibm-plex-mono.txt")
        ),
    )?;
    fs::write(
        out.join("site.css"),
        include_str!("site.css").replace("url(/", "url("),
    )?;
    fs::write(out.join("_headers"),"/*
  Content-Security-Policy: default-src 'none'; style-src 'self'; script-src 'self'; img-src 'self'; font-src 'self'; frame-ancestors 'none'; form-action 'none'; base-uri 'none'
  X-Content-Type-Options: nosniff
  Referrer-Policy: no-referrer
")?;
    fs::write(
        out.join("404.html"),
        r#"<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Page not found | Pilsner</title><link rel="stylesheet" href="/site.css"><main class="subpage shell"><h1>Page not found.</h1><p class="intro"><a href="/">Back to Pilsner</a></p></main></html>"#,
    )?;
    fs::write(
        dir.join("wrangler.jsonc"),
        r#"{
  "name": "pilsner-site",
  "compatibility_date": "2026-12-01",
  "workers_dev": false,
  "preview_urls": false,
  "assets": { "directory": "./public", "not_found_handling": "404-page" }
}
"#,
    )?;
    println!("Created {}", out.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_pages_keep_contact_links_without_service_routes() {
        for routes in ROUTES.windows(2) {
            let html = page(routes[0], routes[1]);
            for mailbox in ["info", "sales", "support", "security", "legal"] {
                assert!(html.contains(&format!("href=\"mailto:{mailbox}@pilsner.app\"")));
            }
            assert!(!html.contains("href=\"sales.html\""));
        }
    }
}
