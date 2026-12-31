//! Assemble only the public, static part of the site. No database or account keys.
use std::{env, fs, io, path::Path};

mod analytics;
mod changelog;
mod guides;
mod releases;
use guides::GUIDES;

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
    let guide = GUIDES.iter().find(|g| g.path == route);
    let content = guide.map_or_else(
        || {
            std::borrow::Cow::Borrowed(
                &main[main.find(&marker(route)).unwrap()..main.find(&marker(next)).unwrap()],
            )
        },
        guides::Guide::render,
    );
    let content = content.replacen(
        &format!("data-page=\"{route}\" hidden"),
        &format!("data-page=\"{route}\""),
        1,
    );
    let mut result = public_only(&format!(
        "{head}<main id=\"main\">\n{content}</main>{footer}"
    ))
    .replace("<script src=\"/site.js\" type=\"module\"></script>", "")
    .replace(r#"<link rel="preload" href="/fonts/manrope.woff2" as="font" type="font/woff2" crossorigin>"#, "")
    .replace("src=\"/demo.js\" type=\"module\"", "src=\"/demo.js\" defer")
    .replace("class=\"mast shell\"", "class=\"mast shell public-nav\"")
    .replace(
        " Enterprise customers can download a license from their account.",
        "",
    );
    if route == "/pricing" {
        result = result.replace("<h2>Enterprise license</h2>", "<h2>Enterprise license</h2><p class=\"note\">Licensed per enrolled machine. <a href=\"/contact#sales\">Contact sales for pricing</a>.</p>");
    }
    let (title, description) = guide.map(|g| (g.title, g.description)).unwrap_or(match route {
        "/pricing" => ("Pricing", "Use Pilsner for free. See what an Enterprise license unlocks and how to count enrolled machines."),
        "/docs" => ("Documentation", "Start a workspace, run an agent, and manage Pilsner on your own machines."),
        "/download" => ("Downloads", "Check the Pilsner release catalog and verify a downloaded build."),
        _ => ("One workspace for your coding agents", "Run coding agents in parallel on your own machines. Give each task a separate Git worktree and review changes together in Pilsner."),
    });
    let title = if title.starts_with("Pilsner vs ") {
        format!("{title} | Coding agent comparison")
    } else {
        format!("Pilsner - {title}")
    };
    result = guides::with_metadata(guides::with_search(&result), &title, description);
    let url = format!("https://pilsner.app{route}");
    result.insert_str(
        result.find("<title>").unwrap(),
        &format!("<link rel=\"canonical\" href=\"{url}\">\n"),
    );
    assert_eq!(
        result.matches("<form").count(),
        usize::from(route == "/contact")
    );
    for private in [
        "mailto:",
        "@pilsner.app",
        "href=\"/api/",
        "href=\"/account\"",
        "href=\"/sales\"",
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

// Only file previews need relative links and explicit .html extensions.
fn offline_links(html: &str, slug: &str) -> String {
    let prefix = "../".repeat(slug.matches('/').count());
    let mut result = html
        .replace("href=\"/#", "href=\"/index.html#")
        .replace("href=\"/\"", "href=\"/index.html\"");
    for path in ROUTES[1..4]
        .iter()
        .copied()
        .chain(GUIDES.iter().map(|g| g.path))
    {
        let slug = &path[1..];
        result = result
            .replace(
                &format!("href=\"/{slug}\""),
                &format!("href=\"/{slug}.html\""),
            )
            .replace(
                &format!("href=\"/{slug}#"),
                &format!("href=\"/{slug}.html#"),
            )
            .replace(
                &format!("href=\"/{slug}?"),
                &format!("href=\"/{slug}.html?"),
            );
    }
    result
        .replace("href=\"/", &format!("href=\"{prefix}"))
        .replace("src=\"/", &format!("src=\"{prefix}"))
}

fn main() -> io::Result<()> {
    let mut args = env::args_os().skip(1);
    let destination = args
        .next()
        .expect("usage: pilsner-site NEW_DIRECTORY [--production] [--releases FILE]");
    let mut production = false;
    let mut catalog = None;
    while let Some(flag) = args.next() {
        if flag == "--production" && !production {
            production = true;
        } else if flag == "--releases" && catalog.is_none() {
            let path = args.next().expect("expected a release catalog");
            catalog = Some(releases::Catalog::parse(&fs::read_to_string(path)?)?);
        } else {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "unexpected option"));
        }
    }
    let catalog = catalog.unwrap_or_default();
    let history = changelog::History::parse(include_str!("../../CHANGELOG.md"))?;
    let dir = Path::new(&destination);
    let pages: Vec<_> = ROUTES
        .windows(2)
        .map(|pair| (pair[0], page(pair[0], pair[1])))
        .chain(
            GUIDES
                .iter()
                .map(|guide| (guide.path, page(guide.path, ""))),
        )
        .collect();
    fs::create_dir(dir)?;
    let out = dir.join("public");
    fs::create_dir(&out)?;
    fs::create_dir(out.join("fonts"))?;
    if production {
        fs::write(out.join("share-card.png"), include_bytes!("share-card.png"))?;
        let urls = pages
            .iter()
            .map(|(route, _)| format!("  <url><loc>https://pilsner.app{route}</loc></url>\n"))
            .collect::<String>();
        fs::write(
            out.join("sitemap.xml"),
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n{urls}</urlset>\n"
            ),
        )?;
        fs::write(
            out.join("robots.txt"),
            "User-agent: *\nAllow: /\nSitemap: https://pilsner.app/sitemap.xml\n",
        )?;
    }
    for (route, source) in &pages {
        let route = *route;
        let mut html = source.clone();
        if route == "/download" {
            html = catalog.render(html, &history);
        } else if route == "/changelog" {
            html = history.render(html);
        }
        let slug = if route == "/" { "index" } else { &route[1..] };
        if production {
            html = analytics::tag(html).replace(
                r#"data-contact-mode="embedded""#,
                r#"data-contact-mode="public" data-sitekey="0x4AAAAAAGzIDRXJVptCdEHS""#,
            );
            let title = html
                .split_once("<title>")
                .unwrap()
                .1
                .split_once("</title>")
                .unwrap()
                .0;
            let description = html
                .split_once("<meta name=\"description\" content=\"")
                .unwrap()
                .1
                .split_once("\">")
                .unwrap()
                .0;
            let tags = format!(
                r#"<meta property="og:url" content="https://pilsner.app{route}">
<meta property="og:title" content="{title}">
<meta property="og:description" content="{description}">
<meta property="og:image" content="https://pilsner.app/share-card.png">
<meta property="og:image:width" content="1200">
<meta property="og:image:height" content="630">
<meta property="og:image:alt" content="Pilsner: All your coding agents. One workspace.">
<meta name="twitter:card" content="summary_large_image">
<meta name="twitter:image" content="https://pilsner.app/share-card.png">
<meta name="twitter:image:alt" content="Pilsner: All your coding agents. One workspace.">
<meta name="twitter:title" content="{title}">
<meta name="twitter:description" content="{description}">
"#
            );
            html.insert_str(html.find("<title>").unwrap(), &tags);
            if !catalog.has_stable() {
                html = html.replace("<div class=\"hero-copy shell\">", "<div class=\"hero-copy shell\"><p class=\"eyebrow\">Public release &middot; Download Pilsner today</p>");
            }
        } else {
            html = offline_links(&html, slug).replace(
                r#"data-contact-mode="embedded""#,
                r#"data-contact-mode="preview""#,
            );
        }
        let file = out.join(format!("{slug}.html"));
        fs::create_dir_all(file.parent().unwrap())?;
        fs::write(file, html)?;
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
    let policy = if production {
        analytics::POLICY
    } else {
        "default-src 'none'; style-src 'self'; script-src 'self'; img-src 'self'; font-src 'self'; frame-ancestors 'none'; form-action 'none'; base-uri 'none'"
    };
    fs::write(
        out.join("_headers"),
        format!(
            "/*
  Content-Security-Policy: {policy}
  X-Content-Type-Options: nosniff
  Referrer-Policy: no-referrer
"
        ),
    )?;
    let missing = r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Page not found | Pilsner</title><link rel="stylesheet" href="/site.css"></head><body><main class="subpage shell"><h1>Page not found.</h1><p class="intro"><a href="/">Back to Pilsner</a></p></main><footer class="shell footer-base"><span class="footer-trademark">Pilsner is a trademark of MCP Capital LLC.</span></footer></body></html>"#;
    fs::write(
        out.join("404.html"),
        if production {
            analytics::tag(missing.into())
        } else {
            offline_links(missing, "404")
        },
    )?;
    let config = if production {
        fs::write(
            dir.join("contact.mjs"),
            include_bytes!("worker/contact.mjs"),
        )?;
        include_str!("worker/wrangler.jsonc")
    } else {
        r#"{
  "name": "pilsner-site",
  "compatibility_date": "2026-12-01",
  "workers_dev": false,
  "preview_urls": false,
  "assets": { "directory": "./public", "not_found_handling": "404-page" }
}
"#
    };
    fs::write(dir.join("wrangler.jsonc"), config)?;
    println!("Created {}", out.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_pages_keep_contact_links_without_service_routes() {
        for (route, html) in ROUTES
            .windows(2)
            .map(|r| (r[0], page(r[0], r[1])))
            .chain(GUIDES.iter().map(|g| (g.path, page(g.path, ""))))
        {
            assert_eq!(html.matches("data-page=").count(), 1, "{route}");
            assert!(!html.contains(&format!("data-page=\"{route}\" hidden")));
            assert_eq!(html.matches("<h1").count(), 1, "{route}");
            assert_eq!(
                html.matches("Pilsner is a trademark of MCP Capital LLC.").count(),
                1,
                "{route}",
            );
            let marks = html.matches("Pilsner<sup aria-hidden=\"true\">&trade;</sup>").count();
            assert_eq!(marks, usize::from(matches!(route, "/" | "/download" | "/pricing")), "{route}");
            assert!(html.contains("href=\"/contact\""));
            assert!(!html.contains("mailto:"));
            assert!(!html.contains("@pilsner.app"));
            assert!(!html.contains("href=\"/sales\""));
            assert!(!html.contains("href=\"/account\""));
        }
    }
}
