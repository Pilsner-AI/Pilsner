//! Production bootstrap for the site's existing Google Tag Manager container.

// The hash covers exactly the bytes emitted between the script tags by `tag`.
// Google Analytics collection can use regional subdomains. Turnstile uses its
// own origin for the contact form widget; the form itself posts to this site.
pub const POLICY: &str = concat!(
    "default-src 'none'; ",
    "style-src 'self'; ",
    "script-src 'self' 'sha256-w7PbeP8cLwVHeT3r3AdfYa7KLQyU6pfweY1ZGUKBJ4w=' ",
    "https://www.googletagmanager.com https://challenges.cloudflare.com; ",
    "img-src 'self' https://*.google-analytics.com https://www.googletagmanager.com; ",
    "font-src 'self'; ",
    "connect-src 'self' https://*.google-analytics.com https://*.analytics.google.com ",
    "https://www.googletagmanager.com; ",
    "frame-src https://challenges.cloudflare.com; ",
    "frame-ancestors 'none'; form-action 'self'; base-uri 'none'",
);

// Limit campaign attribution to standard UTM names and simple identifiers.
// Strip everything else before any Google script can inspect the current URL.
const BOOTSTRAP: &str = r#"(function (w, d) {
  const page = new URL(w.location.href);
  const campaign = new URLSearchParams();
  for (const key of [
    'utm_id', 'utm_source', 'utm_medium', 'utm_campaign', 'utm_term',
    'utm_content', 'utm_source_platform', 'utm_creative_format', 'utm_marketing_tactic'
  ]) {
    const values = page.searchParams.getAll(key);
    if (values.length === 1 && /^[a-z0-9][a-z0-9._~-]{0,99}$/i.test(values[0])) {
      campaign.set(key, values[0]);
    }
  }
  page.search = campaign.toString();
  if (page.href !== w.location.href) {
    w.history.replaceState(w.history.state, '', page.href);
  }

  const dataLayer = w.dataLayer = w.dataLayer || [];
  function gtag() { dataLayer.push(arguments); }
  gtag('set', {
    page_location: page.origin + page.pathname + page.search,
    page_referrer: d.referrer ? new URL(d.referrer).origin : ''
  });
  dataLayer.push({ 'gtm.start': Date.now(), event: 'gtm.js' });
  const tag = d.createElement('script');
  tag.async = true;
  tag.src = 'https://www.googletagmanager.com/gtm.js?id=GTM-K257HMPM';
  tag.referrerPolicy = 'no-referrer';
  d.head.appendChild(tag);
})(window, document);"#;
const SCRIPT: &str = "\n<script id=\"pilsner-analytics\">";

pub fn tag(mut html: String) -> String {
    let after_head = html
        .find("<head>")
        .expect("production page requires a head")
        + "<head>".len();
    if !html[after_head..].starts_with(SCRIPT) {
        html.insert_str(after_head, &format!("{SCRIPT}{BOOTSTRAP}</script>"));
    }
    html
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inserts_one_container_directly_after_the_head() {
        let input = "<html><head><title>Atlas</title></head><body>Home</body></html>";
        let tagged = tag(input.into());
        assert!(tagged.starts_with(&format!("<html><head>{SCRIPT}{BOOTSTRAP}</script>")));
        assert!(tagged.ends_with("<title>Atlas</title></head><body>Home</body></html>"));
        assert_eq!(tagged.matches("GTM-K257HMPM").count(), 1);
        assert_eq!(tag(tagged.clone()), tagged);
    }
}
