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

fn logo(name: &str) -> Option<&'static str> {
    let name = name.to_lowercase();
    // Whole words: "Violeta" isn't IOL.
    let words = format!(" {} ", name.split(|c: char| !c.is_alphanumeric()).collect::<Vec<_>>().join(" "));
    LOGOS.iter().find(|(w, _)| words.contains(&format!(" {w} "))).map(|x| x.1)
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
    }
}
