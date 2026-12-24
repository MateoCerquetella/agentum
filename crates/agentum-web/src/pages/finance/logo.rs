//! An account's icon: the bank's or card's own logo when its name says which (the files are in
//! crates/agentum/public/logos, nothing is fetched from outside), else a drawing for its kind.
use agentum_ui::prelude::*;

/// Words of an account's name → its logo. The card's brand comes before its bank.
const LOGOS: [(&str, &str); 20] = [
    ("mastercard", "mastercard"),
    ("master card", "mastercard"),
    ("visa", "visa"),
    ("bbva", "bbva"),
    ("belo", "belo"),
    ("binance", "binance"),
    ("brubank", "brubank"),
    ("galicia", "galicia"),
    ("invertironline", "iol"),
    ("iol", "iol"),
    ("lemon", "lemon"),
    ("mercado pago", "mercadopago"),
    ("mercadopago", "mercadopago"),
    ("naranja", "naranjax"),
    ("payoneer", "payoneer"),
    ("paypal", "paypal"),
    ("uala", "uala"),
    ("ualá", "uala"),
    ("wallbit", "wallbit"),
    ("wise", "wise"),
];

/// A payee's words → its mark in logos/apps (drawn from Simple Icons, CC0).
const APPS: [(&str, &str); 45] = [
    ("1password", "1password"),
    ("apple music", "applemusic"),
    ("apple tv", "appletv"),
    ("icloud", "icloud"),
    ("apple", "apple"),
    ("audible", "audible"),
    ("bitwarden", "bitwarden"),
    ("anthropic", "claude"),
    ("claude", "claude"),
    ("cloudflare", "cloudflare"),
    ("crunchyroll", "crunchyroll"),
    ("cursor", "cursor"),
    ("digitalocean", "digitalocean"),
    ("dropbox", "dropbox"),
    ("duolingo", "duolingo"),
    ("figma", "figma"),
    ("github", "github"),
    ("google one", "googleone"),
    ("google storage", "googleone"),
    ("hbo", "hbomax"),
    ("hbo max", "hbomax"),
    ("hbomax", "hbomax"),
    ("hetzner", "hetzner"),
    ("jetbrains", "jetbrains"),
    ("linear", "linear"),
    ("mubi", "mubi"),
    ("netflix", "netflix"),
    ("nordvpn", "nordvpn"),
    ("notion", "notion"),
    ("patreon", "patreon"),
    ("perplexity", "perplexity"),
    ("playstation", "playstation"),
    ("proton", "proton"),
    ("spotify", "spotify"),
    ("steam", "steam"),
    ("steamgames", "steam"),
    ("strava", "strava"),
    ("tailscale", "tailscale"),
    ("telegram", "telegram"),
    ("twitter", "x"),
    ("uber", "uber"),
    ("vercel", "vercel"),
    ("x premium", "x"),
    ("youtube", "youtube"),
    ("youtubepremium", "youtube"),
];

/// Whole words: "Violeta" isn't IOL.
fn find(list: &[(&str, &'static str)], name: &str) -> Option<&'static str> {
    let words = format!(" {} ", name.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" "));
    list.iter().find(|(w, _)| words.contains(&format!(" {w} "))).map(|x| x.1)
}
fn logo(name: &str) -> Option<&'static str> {
    find(&LOGOS, name)
}

/// A payee as an app's icon: its own mark, its bank's, else its first letter.
pub fn tile(name: &str) -> AnyView {
    if let Some(l) = find(&APPS, name) {
        return view! { <span class="pc-tile"><img src=format!("/logos/apps/{l}.svg") alt=""/></span> }.into_any();
    }
    if let Some(l) = logo(name) {
        return view! { <span class="pc-tile bank"><img src=format!("/logos/{l}.png") alt=""/></span> }.into_any();
    }
    let hue = name.bytes().fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32)) % 360;
    let first = name.chars().find(|c| c.is_alphanumeric()).map(|c| c.to_uppercase().to_string()).unwrap_or_default();
    view! { <span class="pc-tile letter" style=format!("--h:{hue}")>{first}</span> }.into_any()
}

fn drawing(name: &str, kind: &str) -> &'static str {
    let name = name.to_lowercase();
    match kind {
        "Property" => "house",
        "Vehicle" => "car",
        "Loan" => "user",
        "Investment" | "Crypto" => "trending-up",
        "CreditCard" => "credit-card",
        "OtherLiability" => "receipt",
        "OtherAsset" => "package",
        _ if ["cash", "efectivo"].iter().any(|w| name.contains(w)) => "money",
        _ => "landmark",
    }
}

#[component]
pub fn AccountIcon(#[prop(into)] name: String, #[prop(into)] kind: String) -> impl IntoView {
    match logo(&name) {
        Some(l) => view! { <span class="fin-side-init logo"><img src=format!("/logos/{l}.png") alt="" loading="lazy"/></span> }.into_any(),
        None => view! { <span class="fin-side-init"><Icon name=drawing(&name, &kind) size=14/></span> }.into_any(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_says_whose_logo() {
        let v: Vec<_> = ["Bank Visa (USD)", "MercadoPago", "Mercado Pago (pesos)", "Violeta", "My IOL", "Belongings"].into_iter().map(logo).collect();
        assert_eq!(v, [Some("visa"), Some("mercadopago"), Some("mercadopago"), None, Some("iol"), None]);
        assert_eq!((drawing("Car", "Vehicle"), drawing("Cash", "Depository"), drawing("Savings", "Depository")), ("car", "money", "landmark"));
        for (_, l) in LOGOS {
            assert!(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../agentum/public/logos/{l}.png")).exists(), "{l}");
        }
        let v: Vec<_> = ["GOOGLE *GOOGLE ONE", "NETFLIX.COM", "DLO*Spotify AB", "Apple Music", "Linearity"].into_iter().map(|n| find(&APPS, n)).collect();
        assert_eq!(v, [Some("googleone"), Some("netflix"), Some("spotify"), Some("applemusic"), None]);
        for (_, l) in APPS {
            assert!(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../agentum/public/logos/apps/{l}.svg")).exists(), "{l}");
        }
    }
}
