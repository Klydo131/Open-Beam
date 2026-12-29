//! The jobs people check two lists for, in their own words: which two files
//! are needed, and which columns those files usually hold.
//!
//! Columns are suggested from their names alone and shown before anything is
//! checked. A wrong column gives a wrong answer that looks right, so when the
//! names do not settle it, nothing is suggested.

use crate::check::is_number;
use beam_odata::{EdmType, EntitySet, Property};

pub struct Job {
    /// In the address, as `kind`.
    pub code: &'static str,
    pub title: &'static str,
    pub finds: &'static str,
    /// Which file goes first and which second.
    pub files: [&'static str; 2],
    /// What to know before trusting the answer.
    pub advice: &'static str,
    pub item: &'static str,
    pub second: &'static str,
    pub amount: &'static str,
    /// Words that name the item. Both lists have to name it the same way, so
    /// the first line that settles it in both is used.
    items: &'static [&'static [&'static str]],
    /// Words that name what an item is split into, matched together with it.
    also: &'static [&'static str],
    /// Words that name the amount in each list, the clearest first.
    amounts: [&'static [&'static [&'static str]]; 2],
    /// Words that say a number is something else.
    not_amounts: &'static [&'static str],
}

const PARTS: &[&str] = &["sku", "part", "item", "material", "article", "product"];

pub const JOBS: [Job; 3] = [
    Job {
        code: "freight",
        title: "A freight invoice",
        finds: "Overcharges, and charges for shipments you never agreed",
        files: [
            "What you agreed to pay for each shipment, from your quotes or your own system",
            "What the carrier billed for each shipment",
        ],
        advice: "Both lists need the same shipment number, and amounts in one currency. Compare both with tax or both without.",
        item: "Which column is the shipment number?",
        second: "Is one shipment several charges, in both lists? Which column says which? (optional)",
        amount: "Which column is the price of the shipment?",
        items: &[
            &["shipment", "consignment"],
            &["waybill", "airwaybill", "awb", "hawb", "tracking", "pro"],
            &["bol", "bill of lading", "container"],
            &["load", "job"],
            &["order", "po"],
        ],
        also: &[],
        amounts: [
            &[
                &["agreed", "contracted", "quoted", "expected"],
                &["total"],
                &["price", "amount", "charge", "charges", "cost"],
                &["rate"],
            ],
            &[
                &["billed", "invoiced", "charged"],
                &["total"],
                &["price", "amount", "charge", "charges", "cost"],
            ],
        ],
        not_amounts: &[
            "fuel", "surcharge", "discount", "qty", "quantity", "pieces", "pallets", "weight", "volume", "distance",
        ],
    },
    Job {
        code: "goods",
        title: "Goods received",
        finds: "Short deliveries, too much delivered, and orders that never came",
        files: [
            "What you ordered, with the quantity",
            "What arrived, with the quantity counted at the door",
        ],
        advice: "Rows with the same number are added up. If one order holds several parts, choose the part below too, or a missing part can hide behind an extra one.",
        item: "Which column is the order or part number?",
        second: "Which column is the part on the order? (optional)",
        amount: "Which column is the quantity?",
        items: &[
            &["order", "po"],
            PARTS,
            &["delivery", "shipment", "asn"],
        ],
        also: PARTS,
        amounts: [
            &[&["ordered"], &["qty", "quantity", "pieces", "pcs", "units"]],
            &[
                &["received", "delivered"],
                &["qty", "quantity", "pieces", "pcs", "units"],
            ],
        ],
        not_amounts: &["price", "cost", "value", "amount", "weight", "rejected", "damaged"],
    },
    Job {
        code: "stock",
        title: "A stock count",
        finds: "Parts to count again, and parts the system does not know",
        files: ["What the system says you have", "What was counted"],
        advice: "Take the system figures at the time of the count, or everything moved since will look like a mistake. Rows with the same part are added up over all places, unless you choose the place below too.",
        item: "Which column is the part number?",
        second: "Which column is the place, such as the shelf or the warehouse? (optional)",
        amount: "Which column is the quantity?",
        items: &[PARTS],
        also: &["location", "bin", "shelf", "warehouse", "site"],
        amounts: [
            &[
                &["system", "book", "on hand", "onhand", "expected"],
                &["stock"],
                &["qty", "quantity", "balance"],
            ],
            &[&["counted", "count", "actual", "physical"], &["qty", "quantity"]],
        ],
        not_amounts: &["price", "cost", "value", "amount", "weight", "min", "max", "reorder"],
    },
];

/// Words that make a column a number of something, not the thing's name.
const NOT_ITEMS: &[&str] = &[
    "qty",
    "quantity",
    "ordered",
    "received",
    "counted",
    "amount",
    "total",
    "price",
    "cost",
    "value",
    "charge",
    "rate",
    "date",
    "time",
    "status",
    "type",
    "description",
    "desc",
    "name",
    "group",
    "category",
    "weight",
    "unit",
    "line",
    "count",
    "currency",
    "by",
];
/// Words that make a number a name for something, or a price for a part of it.
const NEVER_AMOUNTS: &[&str] = &[
    "no",
    "nr",
    "num",
    "number",
    "id",
    "code",
    "ref",
    "reference",
    "date",
    "year",
    "line",
    "per",
    "unit",
    "pct",
    "percent",
    "tax",
    "vat",
    "gst",
];
const NUMBERS: &[&str] = &["no", "nr", "num", "number", "id", "code", "ref", "reference"];

pub fn job(code: &str) -> Option<&'static Job> {
    JOBS.iter().find(|job| job.code == code)
}

/// `InvoiceTotal`, `invoice_total` and `Invoice Total` as ` invoice total `.
fn words(name: &str) -> String {
    let mut out = String::from(" ");
    let mut small = false;
    for c in name.chars() {
        if !c.is_alphanumeric() || (c.is_uppercase() && small) {
            out.push(' ');
        }
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
        }
        small = c.is_lowercase();
    }
    out.push(' ');
    out.split_whitespace()
        .fold(String::from(" "), |all, word| all + word + " ")
}

fn has(words: &str, any: &[&str]) -> bool {
    any.iter().any(|phrase| words.contains(&format!(" {phrase} ")))
}

/// The one column these words name, if there is one.
fn only<'a>(columns: &[(&'a Property, String)], any: &[&str]) -> Option<&'a str> {
    let named: Vec<_> = columns.iter().filter(|(_, words)| has(words, any)).collect();
    match named[..] {
        [one] => Some(one.0.name.as_str()),
        _ => {
            // Of `part` and `part_no`, the number.
            let mut numbers = named.iter().filter(|(_, words)| has(words, NUMBERS));
            let one = numbers.next()?;
            numbers.next().is_none().then_some(one.0.name.as_str())
        }
    }
}

impl Job {
    /// The columns that name the item in both lists.
    pub fn items<'a>(&self, first: &'a EntitySet, second: &'a EntitySet) -> Option<(&'a str, &'a str)> {
        let (first, second) = (names(first), names(second));
        self.items
            .iter()
            .find_map(|any| Some((only(&first, any)?, only(&second, any)?)))
    }

    /// The columns to match together with `item`, when both lists have them.
    pub fn also<'a>(
        &self,
        first: &'a EntitySet,
        second: &'a EntitySet,
        item: &(String, String),
    ) -> Option<(&'a str, &'a str)> {
        let also = (only(&names(first), self.also)?, only(&names(second), self.also)?);
        (!item.0.is_empty() && also.0 != item.0 && also.1 != item.1).then_some(also)
    }

    /// The amounts to compare, only when both are clear.
    pub fn amounts<'a>(&self, first: &'a EntitySet, second: &'a EntitySet) -> Option<(&'a str, &'a str)> {
        let find = |set: &'a EntitySet, clearest: &[&[&str]]| {
            let columns = named(
                set,
                |p| is_number(p.edm),
                |words| !has(words, NEVER_AMOUNTS) && !has(words, self.not_amounts),
            );
            // Two columns that fit equally well settle nothing, and a vaguer
            // word must not settle it for them.
            let any = clearest
                .iter()
                .find(|any| columns.iter().any(|(_, words)| has(words, any)))?;
            only(&columns, any)
        };
        Some((find(first, self.amounts[0])?, find(second, self.amounts[1])?))
    }
}

/// Columns that can name an item.
fn names(set: &EntitySet) -> Vec<(&Property, String)> {
    let fits = |p: &&Property| !matches!(p.edm, EdmType::Boolean | EdmType::Date | EdmType::DateTimeOffset);
    named(set, fits, |words| !has(words, NOT_ITEMS))
}

fn named(set: &EntitySet, fits: impl Fn(&&Property) -> bool, says: impl Fn(&str) -> bool) -> Vec<(&Property, String)> {
    set.properties
        .iter()
        .filter(|p| p.name != beam_engine::ROW_KEY)
        .filter(fits)
        .map(|p| (p, words(&p.name)))
        .filter(|(_, words)| says(words))
        .collect()
}
