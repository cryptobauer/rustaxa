//! Edit selected fields in either TOML spelling of an array of tables.

use anyhow::{Context, Result, ensure};
use toml_edit::{Array, InlineTable, Item, Table, Value};

/// Gets an existing row or appends the next row in the original array format.
pub(super) fn row_at(rows: &mut Item, index: usize) -> Result<&mut Item> {
    if rows.is_none() {
        *rows = toml_edit::value(Array::new());
    }
    if rows.get(index).is_none() {
        if let Some(tables) = rows.as_array_of_tables_mut() {
            ensure!(index == tables.len(), "missing preceding TOML row");
            tables.push(Table::new());
        } else {
            let array = rows.as_array_mut().context("expected TOML rows")?;
            ensure!(index == array.len(), "missing preceding TOML row");
            array.push(InlineTable::new());
        }
    }
    let row = rows.get_mut(index).context("missing TOML row")?;
    ensure!(row.is_table_like(), "expected a TOML table");
    Ok(row)
}

/// Removes surplus entries when a CLI option replaces the complete list.
pub(super) fn truncate(rows: &mut Item, length: usize) -> Result<()> {
    if let Some(tables) = rows.as_array_of_tables_mut() {
        for index in (length..tables.len()).rev() {
            tables.remove(index);
        }
    } else {
        let array = rows.as_array_mut().context("expected TOML rows")?;
        for index in (length..array.len()).rev() {
            array.remove(index);
        }
    }
    Ok(())
}

/// Preserves unchanged scalar spelling and comments next to a changed value.
pub(super) fn set_scalar(item: &mut Item, next: impl Into<Value>) {
    let mut next = next.into();
    if let Some(old) = item.as_value() {
        let same = match &next {
            Value::Boolean(value) => old.as_bool() == Some(*value.value()),
            Value::Integer(value) => old.as_integer() == Some(*value.value()),
            Value::String(value) => old.as_str() == Some(value.value().as_str()),
            _ => false,
        };
        if same {
            return;
        }
        *next.decor_mut() = old.decor().clone();
    }
    *item = Item::Value(next);
}
