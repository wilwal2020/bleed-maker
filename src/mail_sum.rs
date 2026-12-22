//! A short summary of an order that came by mail, made by Gemini, and what could be done
//! with its files.

use serde_json::{Value, json};

use crate::{
    ai_http::{self, Failure, Stop},
    gemini::{self, GOOGLE},
    mail::Mail,
};

/// What a summary can tell. Those that aren't wanted are left out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Field {
    Customer,
    Amount,
    Size,
    Print,
    Delivery,
    Address,
    Marking,
    Notes,
}

impl Field {
    pub const ALL: [Field; 8] =
        [Field::Customer, Field::Amount, Field::Size, Field::Print, Field::Delivery, Field::Address, Field::Marking, Field::Notes];

    pub fn name(self) -> &'static str {
        match self {
            Field::Customer => "Customer",
            Field::Amount => "Amount",
            Field::Size => "Size",
            Field::Print => "Print",
            Field::Delivery => "Delivery date",
            Field::Address => "Delivery address",
            Field::Marking => "Marking",
            Field::Notes => "Other notes",
        }
    }

    /// How it is called in the settings file.
    pub fn key(self) -> &'static str {
        match self {
            Field::Customer => "customer",
            Field::Amount => "amount",
            Field::Size => "size",
            Field::Print => "print",
            Field::Delivery => "delivery",
            Field::Address => "address",
            Field::Marking => "marking",
            Field::Notes => "notes",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|field| field.key() == key)
    }
}

/// One thing that was ordered.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Order {
    /// The attached file it is about, if that is clear.
    pub file: String,
    pub what: String,
    pub amount: String,
    /// In centimetres, of the logo itself. Nothing if not given.
    pub width: Option<f32>,
    pub height: Option<f32>,
    pub print: String,
    /// A sheet that is ready, laid out 1:1, which only needs bleed.
    pub sheet: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Summary {
    pub customer: String,
    pub orders: Vec<Order>,
    pub delivery: String,
    pub address: String,
    pub marking: String,
    pub notes: String,
}

/// A size that a logo is wanted in: a width, a height, or both for a box it fits in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Wish {
    pub width: Option<f32>,
    pub height: Option<f32>,
}

impl Wish {
    pub fn name(self) -> String {
        let cm = |v: f32| crate::single::short(v).replace('.', ",");
        match (self.width, self.height) {
            (Some(w), Some(h)) => format!("{} × {} cm", cm(w), cm(h)),
            (Some(w), None) => format!("{} cm wide", cm(w)),
            (None, Some(h)) => format!("{} cm tall", cm(h)),
            (None, None) => String::new(),
        }
    }
}

/// Something that could be done with the files of a mail.
#[derive(Clone, Debug, PartialEq)]
pub enum Suggestion {
    /// Make a logo in these sizes. Without a file, it is the files that are chosen.
    Single { file: Option<String>, sizes: Vec<Wish> },
    /// Sheets that only need bleed.
    Bleed { file: Option<String> },
}

impl Suggestion {
    /// The file it is about, if that is known.
    pub fn file(&self) -> Option<&str> {
        let (Suggestion::Single { file, .. } | Suggestion::Bleed { file }) = self;
        file.as_deref()
    }

    /// `others` is whether some of the chosen files have a suggestion of their own.
    pub fn text(&self, others: bool) -> String {
        let chosen = if others { "the other files" } else { "the chosen files" };
        let file = |file: &Option<String>| file.as_ref().map_or_else(|| chosen.to_owned(), |file| format!("“{file}”"));
        match self {
            Suggestion::Single { file: name, sizes } => {
                let sizes: Vec<String> = sizes.iter().map(|size| size.name()).collect();
                format!("Single logo: {} at {}", file(name), and_list(&sizes))
            }
            Suggestion::Bleed { file: name } => format!("Add bleed: {}", file(name)),
        }
    }
}

/// The sizes that suggestions have for a file: its own, or else those that aren't about a
/// file that is known. Nothing for a file that is only to get bleed.
pub fn sizes_of(suggestions: &[Suggestion], file: &str) -> Vec<Wish> {
    let sizes = |about: Option<&str>| {
        suggestions.iter().find_map(|suggestion| match suggestion {
            Suggestion::Single { sizes, .. } if suggestion.file() == about => Some(sizes.clone()),
            _ => None,
        })
    };
    let named = suggestions.iter().any(|suggestion| suggestion.file() == Some(file));
    sizes(if named { Some(file) } else { None }).unwrap_or_default()
}

pub fn and_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

impl Summary {
    /// The lines to show: what each is, and what it says. Only those that are wanted and
    /// have something in them.
    pub fn lines(&self, wanted: impl Fn(Field) -> bool) -> Vec<(String, String)> {
        let mut lines = Vec::new();
        let put = |lines: &mut Vec<(String, String)>, field: Field, label: String, text: &str| {
            if wanted(field) && !text.trim().is_empty() {
                lines.push((label, text.trim().to_owned()));
            }
        };
        put(&mut lines, Field::Customer, Field::Customer.name().into(), &self.customer);
        let several = self.orders.len() > 1;
        for (number, order) in self.orders.iter().enumerate() {
            let mut about = Vec::new();
            if !order.what.trim().is_empty() {
                about.push(order.what.trim().to_owned());
            }
            if !order.file.trim().is_empty() && !order.what.contains(order.file.trim()) {
                about.push(format!("({})", order.file.trim()));
            }
            let mut parts: Vec<String> = Vec::new();
            if wanted(Field::Amount) && !order.amount.trim().is_empty() {
                parts.push(order.amount.trim().to_owned());
            }
            if wanted(Field::Size) {
                let size = Wish { width: order.width, height: order.height }.name();
                if !size.is_empty() {
                    parts.push(size);
                }
            }
            if wanted(Field::Print) && !order.print.trim().is_empty() {
                parts.push(order.print.trim().to_owned());
            }
            let label = if several { format!("Order {}", number + 1) } else { "Order".to_owned() };
            let text = [about.join(" "), parts.join(" · ")].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(": ");
            if !text.is_empty() {
                lines.push((label, text));
            }
        }
        put(&mut lines, Field::Delivery, Field::Delivery.name().into(), &self.delivery);
        put(&mut lines, Field::Address, Field::Address.name().into(), &self.address);
        put(&mut lines, Field::Marking, Field::Marking.name().into(), &self.marking);
        put(&mut lines, Field::Notes, Field::Notes.name().into(), &self.notes);
        lines
    }

    /// The summary as text, to copy.
    pub fn text(&self, wanted: impl Fn(Field) -> bool) -> String {
        self.lines(wanted).into_iter().map(|(label, text)| format!("{label}: {text}")).collect::<Vec<_>>().join("\n")
    }

    /// What could be done with the files: each file that has sizes goes to Single logo
    /// with all of them, and sheets get bleed. `files` are the names of those that can be
    /// used.
    pub fn suggestions(&self, files: &[String]) -> Vec<Suggestion> {
        let known = |name: &str| -> Vec<String> {
            let name = name.trim();
            if name.is_empty() {
                return Vec::new();
            }
            let same = files.iter().find(|file| file.eq_ignore_ascii_case(name));
            let stem = |file: &str| std::path::Path::new(file).file_stem().map(|stem| stem.to_string_lossy().to_lowercase()).unwrap_or_default();
            if let Some(one) = same.or_else(|| files.iter().find(|file| stem(file) == stem(name))) {
                return vec![one.clone()];
            }
            // One order can name more files, as in "a.png, b.png".
            let name = name.to_lowercase();
            files.iter().filter(|file| name.contains(&file.to_lowercase())).cloned().collect()
        };
        // When there is only one file, everything is about that one.
        let only = (files.len() == 1).then(|| files[0].clone());
        let mut found: Vec<Suggestion> = Vec::new();
        for order in &self.orders {
            let named = known(&order.file);
            let about: Vec<Option<String>> = if named.is_empty() { vec![only.clone()] } else { named.into_iter().map(Some).collect() };
            let wish = Wish { width: order.width.filter(|v| *v > 0.0), height: order.height.filter(|v| *v > 0.0) };
            for file in about {
                if order.sheet {
                    let new = Suggestion::Bleed { file };
                    if !found.contains(&new) {
                        found.push(new);
                    }
                    continue;
                }
                if wish.width.is_none() && wish.height.is_none() {
                    continue;
                }
                let same = found.iter_mut().find_map(|suggestion| match suggestion {
                    Suggestion::Single { file: other, sizes } if *other == file => Some(sizes),
                    _ => None,
                });
                match same {
                    Some(sizes) if !sizes.contains(&wish) => sizes.push(wish),
                    Some(_) => {}
                    None => found.push(Suggestion::Single { file, sizes: vec![wish] }),
                }
            }
        }
        for suggestion in &mut found {
            if let Suggestion::Single { sizes, .. } = suggestion {
                sizes.truncate(crate::settings::MOST_SIZES);
            }
        }
        found
    }
}

/// The model that reads the mails. Without thinking first it answers in two or three seconds instead of
/// half a minute, and as well: the fields are written in the mail.
pub const MODEL: &str = "gemini-flash-latest";

/// Answers in a second, if the other one won't be told not to think.
const LITE: &str = "gemini-flash-lite-latest";

/// At most this much of the text is sent.
const LONGEST: usize = 12_000;

/// What is asked.
pub fn prompt(mail: &Mail, files: &[String]) -> String {
    let mut text: String = mail.text.chars().take(LONGEST).collect();
    if mail.text.chars().count() > LONGEST {
        text.push_str("\n[…]");
    }
    let files = if files.is_empty() { "none".to_owned() } else { files.join(", ") };
    format!(
        "This mail is an order for a print shop that makes heat transfers. Read it and fill in the fields. \
         Write the values short, in the language of the mail, as they are written there. Leave a field empty \
         when the mail doesn't say it. Don't guess.\n\
         - customer: who orders, the company or person the order is for (not the print shop, and not someone who only forwarded it).\n\
         - orders: one for each thing that is ordered. file: the attached file it is about, exactly as in the list of files, \
         if that is clear. what: what it is, in a few words. amount: how many, with the unit. width_cm and height_cm: the size \
         of the print in centimetres if given, 0 if not; a size like \"28 cm\" or \"28 cm bredde\" is the width. A4 is 21 × 29,7 \
         and A3 29,7 × 42, but only fill in a size if the print itself is that large. print: colours or kind of print, and \
         cutting. sheet: true if it is a sheet or page with logos that is printed as it is (like \"A2 ark\", \"ligger 1:1\", \
         \"vedlagte ark\"), false for a logo that is made in a size.\n\
         - delivery: when it is to be delivered or picked up. address: where to deliver it.\n\
         - marking: what the package or order is to be marked with, like an order number or a name.\n\
         - notes: anything else that matters for making it, in one short sentence.\n\n\
         Attached files: {files}\n\nSubject: {}\nFrom: {}\nDate: {}\n\n{text}",
        mail.subject, mail.from, mail.date
    )
}

/// The request to Gemini, for an answer that fits the fields.
pub fn body(prompt: &str, think: bool) -> String {
    let text = json!({ "type": "STRING" });
    let order = json!({
        "type": "OBJECT",
        "properties": {
            "file": text, "what": text, "amount": text,
            "width_cm": { "type": "NUMBER" }, "height_cm": { "type": "NUMBER" },
            "print": text, "sheet": { "type": "BOOLEAN" }
        },
        "required": ["what", "amount", "width_cm", "height_cm", "sheet"]
    });
    let schema = json!({
        "type": "OBJECT",
        "properties": {
            "customer": text,
            "orders": { "type": "ARRAY", "items": order },
            "delivery": text, "address": text, "marking": text, "notes": text
        },
        "required": ["customer", "orders", "delivery", "address", "marking", "notes"]
    });
    let mut body = json!({
        "contents": [{ "role": "user", "parts": [{ "text": prompt }] }],
        "generationConfig": { "temperature": 0, "responseMimeType": "application/json", "responseSchema": schema }
    });
    if !think {
        body["generationConfig"]["thinkingConfig"] = json!({ "thinkingBudget": 0 });
    }
    body.to_string()
}

/// The summary in Gemini's answer.
pub fn read_answer(answer: &Value) -> Result<Summary, String> {
    let parts = answer.pointer("/candidates/0/content/parts").and_then(Value::as_array);
    let text: String = parts.into_iter().flatten().filter_map(|part| part.get("text").and_then(Value::as_str)).collect();
    if text.trim().is_empty() {
        let why = answer.pointer("/promptFeedback/blockReason").and_then(Value::as_str).unwrap_or("no text");
        return Err(format!("Google gave no summary ({why})"));
    }
    let found: Value = serde_json::from_str(text.trim()).map_err(|e| format!("Google's summary can't be read ({e})"))?;
    let words = |value: &Value, name: &str| value.get(name).and_then(Value::as_str).unwrap_or_default().trim().to_owned();
    let cm = |value: &Value, name: &str| value.get(name).and_then(Value::as_f64).map(|v| v as f32).filter(|v| v.is_finite() && *v > 0.0 && *v < 500.0);
    let orders = found.get("orders").and_then(Value::as_array).into_iter().flatten();
    Ok(Summary {
        customer: words(&found, "customer"),
        orders: orders
            .map(|order| Order {
                file: words(order, "file"),
                what: words(order, "what"),
                amount: words(order, "amount"),
                width: cm(order, "width_cm"),
                height: cm(order, "height_cm"),
                print: words(order, "print"),
                sheet: order.get("sheet").and_then(Value::as_bool).unwrap_or(false),
            })
            .collect(),
        delivery: words(&found, "delivery"),
        address: words(&found, "address"),
        marking: words(&found, "marking"),
        notes: words(&found, "notes"),
    })
}

/// Asks Gemini for a summary of the mail. Takes a few seconds.
pub fn summarise(mail: &Mail, files: &[String], key: &str, stop: &Stop) -> Result<Summary, String> {
    let prompt = prompt(mail, files);
    let headers = format!("x-goog-api-key: {key}\r\ncontent-type: application/json\r\n");
    let ask = |model: &str, think: bool| {
        let url = format!("{GOOGLE}/v1beta/models/{model}:generateContent");
        ai_http::request("POST", &url, &headers, body(&prompt, think).as_bytes(), 90, stop, stop.round())
    };
    let mut answer = ask(MODEL, false);
    // If that name isn't known, another fast model that is.
    if let Ok((404, _)) = answer
        && let Some(model) = other_model(key, stop)
    {
        answer = ask(&model, false);
    }
    // A model that can't be told not to think: the light one, which doesn't.
    if let Ok((400, _)) = answer {
        answer = ask(LITE, true);
    }
    match answer {
        Ok((200, text)) => {
            let answer: Value = serde_json::from_slice(&text).map_err(|e| format!("Google's answer can't be read ({e})"))?;
            read_answer(&answer)
        }
        Ok((status, text)) => Err(gemini::problem(status, &text).0.replace(". Trying again", "")),
        Err(Failure::Stopped) => Err("Stopped".into()),
        Err(Failure::NoAnswer(why)) => Err(format!("Couldn't reach Google: {why}")),
    }
}

/// A fast model that writes text, from those Google has.
fn other_model(key: &str, stop: &Stop) -> Option<String> {
    let headers = format!("x-goog-api-key: {key}\r\n");
    let Ok((200, text)) = ai_http::request("GET", &format!("{GOOGLE}/v1beta/models?pageSize=200"), &headers, &[], 30, stop, stop.round()) else {
        return None;
    };
    let list: Value = serde_json::from_slice(&text).ok()?;
    pick_model(&list)
}

fn pick_model(list: &Value) -> Option<String> {
    let models = list.get("models")?.as_array()?;
    let usable = models.iter().filter(|model| {
        let name = model.get("name").and_then(Value::as_str).unwrap_or_default();
        let writes = model.get("supportedGenerationMethods").and_then(Value::as_array).is_some_and(|ways| ways.iter().any(|way| way == "generateContent"));
        writes && name.contains("flash") && !["image", "tts", "audio", "live", "lite", "embedding", "preview", "exp"].iter().any(|odd| name.contains(odd))
    });
    // The newest has the highest number.
    let name = |model: &Value| model.get("name").and_then(Value::as_str).unwrap_or_default().trim_start_matches("models/").to_owned();
    usable.map(name).max_by(|a, b| version(a).total_cmp(&version(b)))
}

fn version(name: &str) -> f64 {
    name.split('-').find_map(|piece| piece.parse::<f64>().ok()).unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(found: Value) -> Value {
        json!({ "candidates": [{ "content": { "parts": [{ "text": found.to_string() }] } }] })
    }

    #[test]
    fn an_answer_becomes_a_summary_with_suggestions() {
        let found = json!({
            "customer": "Fjellbakken IL",
            "orders": [
                { "file": "Klubblogo.pdf", "what": "Klubblogo", "amount": "40 stk", "width_cm": 28, "height_cm": 0, "print": "2 farger", "sheet": false },
                { "file": "klubblogo", "what": "Klubblogo bryst", "amount": "40 stk", "width_cm": 8.5, "height_cm": 0, "print": "", "sheet": false },
                { "file": "Ark 3.pdf", "what": "Ferdig ark", "amount": "10 ark", "width_cm": 0, "height_cm": 0, "print": "", "sheet": true }
            ],
            "delivery": "fredag 18.12",
            "address": "",
            "marking": "Ordre 1234",
            "notes": ""
        });
        let summary = read_answer(&answer(found)).unwrap();
        assert_eq!(summary.orders.len(), 3);
        assert_eq!(summary.orders[0].height, None);
        let files = ["Klubblogo.pdf".to_owned(), "Ark 3.pdf".to_owned(), "Bilde.jpg".to_owned()];
        let suggestions = summary.suggestions(&files);
        assert_eq!(
            suggestions,
            [
                Suggestion::Single {
                    file: Some("Klubblogo.pdf".into()),
                    sizes: vec![Wish { width: Some(28.0), height: None }, Wish { width: Some(8.5), height: None }]
                },
                Suggestion::Bleed { file: Some("Ark 3.pdf".into()) },
            ]
        );
        assert_eq!(suggestions[0].text(false), "Single logo: “Klubblogo.pdf” at 28 cm wide and 8,5 cm wide");

        // Without amounts or delivery.
        let text = summary.text(|field| !matches!(field, Field::Amount | Field::Delivery));
        assert!(text.contains("Customer: Fjellbakken IL") && text.contains("Order 1: Klubblogo (Klubblogo.pdf): 28 cm wide · 2 farger"));
        assert!(!text.contains("40 stk") && !text.contains("fredag") && text.contains("Marking: Ordre 1234"));
    }

    #[test]
    fn with_one_file_everything_is_about_it() {
        let summary = Summary {
            orders: vec![Order { what: "Logo".into(), width: Some(28.6), height: Some(41.0), ..Default::default() }],
            ..Default::default()
        };
        let suggestions = summary.suggestions(&["bilde.png".to_owned()]);
        assert_eq!(suggestions[0].text(false), "Single logo: “bilde.png” at 28,6 × 41 cm");
        // Without a known file, it is the chosen ones.
        let suggestions = summary.suggestions(&["a.pdf".to_owned(), "b.pdf".to_owned()]);
        assert_eq!(suggestions, [Suggestion::Single { file: None, sizes: vec![Wish { width: Some(28.6), height: Some(41.0) }] }]);
    }

    #[test]
    fn every_file_gets_its_own_sizes() {
        let order = |file: &str, width: f32| Order { file: file.into(), width: Some(width), ..Default::default() };
        let wide = |cm: f32| Wish { width: Some(cm), height: None };
        let files = ["logo - vektor.pdf", "image001.png", "image002.png"].map(str::to_owned);
        // The two pictures are named one by one, in one order, or not at all.
        let ways = [
            vec![order("image001.png", 20.0), order("image002.png", 20.0)],
            vec![order("image001.png, image002.png", 20.0)],
            vec![order("", 20.0)],
        ];
        for pictures in ways {
            let mut orders = vec![order("logo - vektor.pdf", 24.0), order("logo - vektor.pdf", 10.0)];
            orders.extend(pictures);
            let suggestions = Summary { orders, ..Default::default() }.suggestions(&files);
            let sizes = files.each_ref().map(|file| sizes_of(&suggestions, file));
            assert_eq!(sizes, [vec![wide(24.0), wide(10.0)], vec![wide(20.0)], vec![wide(20.0)]]);
        }
        // Not to a file the mail says something else about, or nothing at all.
        let sheet = Order { file: "image001.png".into(), sheet: true, ..Default::default() };
        let suggestions = Summary { orders: vec![order("logo - vektor.pdf", 24.0), sheet], ..Default::default() }.suggestions(&files);
        assert_eq!(files.each_ref().map(|file| sizes_of(&suggestions, file)), [vec![wide(24.0)], vec![], vec![]]);
    }

    #[test]
    fn the_request_asks_for_the_fields() {
        let mail = Mail { subject: "Bestilling".into(), text: "Bestiller 50 stk".into(), ..Default::default() };
        let body: Value = serde_json::from_str(&body(&prompt(&mail, &["logo.pdf".into()]), false)).unwrap();
        let asked = body.pointer("/contents/0/parts/0/text").and_then(Value::as_str).unwrap();
        assert!(asked.contains("Bestiller 50 stk") && asked.contains("Attached files: logo.pdf"));
        assert_eq!(body.pointer("/generationConfig/responseMimeType"), Some(&json!("application/json")));
        assert!(body.pointer("/generationConfig/responseSchema/properties/orders/items/properties/width_cm").is_some());
        // Thinking first took half a minute.
        assert_eq!(body.pointer("/generationConfig/thinkingConfig/thinkingBudget"), Some(&json!(0)));
    }

    /// Shows the text that would be sent for the mails in a folder.
    #[test]
    #[ignore = "needs real mails"]
    fn real_mails() {
        let folder = std::env::var("MAILS").unwrap_or_default();
        for entry in std::fs::read_dir(folder).unwrap().flatten() {
            let file = entry.path();
            if !crate::mail::is_mail(&file) {
                continue;
            }
            let mail = crate::mail::read(&file).unwrap();
            let files: Vec<String> = mail.parts.iter().map(|part| part.name.clone()).collect();
            println!("=== {}\n{}\n", file.display(), prompt(&mail, &files));
        }
    }

    /// Times Gemini models on a made-up mail. Costs a little: it asks Google for real.
    #[test]
    #[ignore = "asks Google"]
    fn time_the_models() {
        let key = crate::ai_key::saved().expect("no key");
        let stop = Stop::default();
        let headers = format!("x-goog-api-key: {key}\r\ncontent-type: application/json\r\n");
        let (_, list) = ai_http::request("GET", &format!("{GOOGLE}/v1beta/models?pageSize=200"), &headers, &[], 30, &stop, 0).unwrap();
        let list: Value = serde_json::from_slice(&list).unwrap();
        for model in list["models"].as_array().unwrap() {
            let name = model["name"].as_str().unwrap_or_default();
            if name.contains("flash") {
                println!("{name}");
            }
        }
        let mail = Mail {
            subject: "Bestilling trykk".into(),
            from: "Kari Nordmann <kari@eksempel.no>".into(),
            date: "Tue, 15 Dec 2026 09:12:00 +0100".into(),
            text: "Hei!\n\nVi i Solbakken Sportsklubb ønsker å bestille 60 stk av vedlagte logo i 26 cm bredde til ryggen, \
                   og 60 stk i 8 cm bredde til brystet. Logoen skal trykkes i hvitt og rødt.\n\nI tillegg 5 stk A3 ark med \
                   sponsorlogoer, ligger 1:1.\n\nVi trenger det innen fredag 8. januar, levering til Storgata 12, 0155 Oslo. \
                   Merk pakken med ordre 4471.\n\nMvh\nKari Nordmann\nSolbakken SK"
                .into(),
            ..Default::default()
        };
        let files = ["Solbakken logo.pdf".to_owned(), "Sponsorark A3.pdf".to_owned()];
        let plain = body(&prompt(&mail, &files), true);
        let with = |thinking: Value| {
            let mut body: Value = serde_json::from_str(&plain).unwrap();
            body["generationConfig"]["thinkingConfig"] = thinking;
            body.to_string()
        };
        let tries = [
            ("gemini-flash-latest", plain.clone()),
            ("gemini-flash-latest", with(json!({ "thinkingBudget": 0 }))),
            ("gemini-flash-lite-latest", plain.clone()),
        ];
        // The way the app asks.
        let start = std::time::Instant::now();
        let summary = summarise(&mail, &files, &key, &stop).unwrap();
        println!("summarise: {:.1} s\n    {}", start.elapsed().as_secs_f32(), summary.text(|_| true).replace('\n', "\n    "));
        if std::env::var("ALL").is_err() {
            return;
        }
        for round in 0..2 {
            for (model, body) in &tries {
                let thinking: Value = serde_json::from_str::<Value>(body).unwrap()["generationConfig"]["thinkingConfig"].clone();
                let start = std::time::Instant::now();
                let url = format!("{GOOGLE}/v1beta/models/{model}:generateContent");
                let answer = ai_http::request("POST", &url, &headers, body.as_bytes(), 90, &stop, 0);
                let seconds = start.elapsed().as_secs_f32();
                match answer {
                    Ok((200, text)) => {
                        let answer: Value = serde_json::from_slice(&text).unwrap();
                        let used = &answer["usageMetadata"];
                        let version = answer["modelVersion"].as_str().unwrap_or_default();
                        println!("{round} {model} ({version}) {thinking}: {seconds:.1} s, in {} out {} thought {}", used["promptTokenCount"], used["candidatesTokenCount"], used["thoughtsTokenCount"]);
                        if round == 0 {
                            let summary = read_answer(&answer).unwrap();
                            println!("    {}", summary.text(|_| true).replace('\n', "\n    "));
                            println!("    {:?}", summary.suggestions(&files).iter().map(|suggestion| suggestion.text(false)).collect::<Vec<_>>());
                        }
                    }
                    Ok((status, text)) => println!("{round} {model} {thinking}: {status} {}", String::from_utf8_lossy(&text).chars().take(200).collect::<String>()),
                    Err(_) => println!("{round} {model} {thinking}: no answer"),
                }
            }
        }
    }

    #[test]
    fn a_fast_model_is_picked_from_the_list() {
        let list = json!({ "models": [
            { "name": "models/gemini-2.5-flash", "supportedGenerationMethods": ["generateContent"] },
            { "name": "models/gemini-3.0-flash", "supportedGenerationMethods": ["generateContent"] },
            { "name": "models/gemini-3.0-flash-image", "supportedGenerationMethods": ["generateContent"] },
            { "name": "models/gemini-3.0-pro", "supportedGenerationMethods": ["generateContent"] },
            { "name": "models/text-embedding-9", "supportedGenerationMethods": ["embedContent"] }
        ]});
        assert_eq!(pick_model(&list).as_deref(), Some("gemini-3.0-flash"));
    }
}
