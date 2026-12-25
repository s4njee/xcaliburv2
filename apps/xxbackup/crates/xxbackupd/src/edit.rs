//! Changes a file as a person would: only what is different, so that comments
//! and the order stay.

use serde::Serialize;
use toml_edit::{DocumentMut, Item, Table, Value};

fn document(value: &impl Serialize) -> Result<DocumentMut, String> {
    let text = toml::to_string(value).map_err(|error| error.to_string())?;
    text.parse()
        .map_err(|error: toml_edit::TomlError| error.to_string())
}

/// `text` says `old` and shall say `new`.
pub fn update<T: Serialize>(text: &str, old: &T, new: &T) -> Result<String, String> {
    let mut target: DocumentMut = text
        .parse()
        .map_err(|error: toml_edit::TomlError| error.to_string())?;
    let (old, new) = (document(old)?, document(new)?);
    merge(target.as_table_mut(), old.as_table(), new.as_table());
    Ok(target.to_string())
}

fn same(a: &Item, b: &Item) -> bool {
    a.to_string() == b.to_string()
}

fn merge(target: &mut Table, old: &Table, new: &Table) {
    for (key, _) in old {
        if !new.contains_key(key) {
            target.remove(key);
        }
    }
    for (key, item) in new {
        if old.get(key).is_some_and(|old| same(old, item)) {
            continue;
        }
        match (target.get_mut(key), old.get(key), item) {
            (Some(Item::Table(target)), Some(Item::Table(old)), Item::Table(new)) => {
                merge(target, old, new);
            }
            (
                Some(Item::ArrayOfTables(target)),
                Some(Item::ArrayOfTables(old)),
                Item::ArrayOfTables(new),
            ) => {
                while target.len() > new.len() {
                    target.remove(target.len() - 1);
                }
                for (index, table) in new.iter().enumerate() {
                    match (target.get_mut(index), old.get(index)) {
                        (Some(target), Some(old)) => merge(target, old, table),
                        _ => target.push(table.clone()),
                    }
                }
            }
            (Some(Item::Value(target)), _, Item::Value(new)) => {
                let decor = target.decor().clone();
                *target = new.clone();
                *target.decor_mut() = decor;
            }
            // Written in another way, such as `retention = { daily = 7 }`.
            (Some(target), _, new) => *target = new.clone(),
            (None, _, new) => {
                let mut new = new.clone();
                if let Item::Value(value) = &mut new {
                    *value.decor_mut() = Value::from(0).decor().clone();
                }
                place(&mut new);
                target.insert(key, new);
            }
        }
    }
}

/// Without its place in the other document the item goes to the end.
fn place(item: &mut Item) {
    match item {
        Item::Table(table) => table.set_position(None),
        Item::ArrayOfTables(tables) => {
            for table in tables.iter_mut() {
                table.set_position(None);
            }
        }
        _ => {}
    }
}
