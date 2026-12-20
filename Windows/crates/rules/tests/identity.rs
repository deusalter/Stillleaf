//! `BookIdentityTests.swift`.
mod common;

use common::*;
use stillleaf_core::new_id;
use stillleaf_rules::BookIdentity;

fn work(title: &str, author: Option<&str>) -> stillleaf_core::BookRecord {
    authored(&new_id(), title, author)
}

#[test]
fn folded_titles_and_reordered_authors_match() {
    assert!(BookIdentity::same_work(
        &work("The Tombs of Atuan", Some("Ursula K. Le Guin")),
        &work("the tombs of atuan", Some("Guin, Ursula K. Le"))
    ));
    assert!(BookIdentity::same_work(
        &work("Anna Karénina", None),
        &work("Anna Karenina", Some("Leo Tolstoy"))
    ));
}

#[test]
fn series_suffix_needs_both_authors() {
    let base = work("A Wizard of Earthsea", Some("Ursula K. Le Guin"));
    let series = work(
        "A Wizard of Earthsea (The Earthsea Cycle Book 1)",
        Some("Le Guin"),
    );
    assert!(BookIdentity::same_work(&base, &series));
    assert!(!BookIdentity::same_work(
        &work("A Wizard of Earthsea", None),
        &series
    ));
    assert!(
        !BookIdentity::same_work(
            &work("Dune", Some("Frank Herbert")),
            &work("Dune Messiah", Some("Frank Herbert"))
        ),
        "short titles never match by prefix"
    );
}

#[test]
fn conflicting_authors_or_titles_do_not_match() {
    assert!(!BookIdentity::same_work(
        &work("Collected Poems", Some("Sylvia Plath")),
        &work("Collected Poems", Some("Philip Larkin"))
    ));
    assert!(!BookIdentity::same_work(
        &work("Emma", Some("Jane Austen")),
        &work("Persuasion", Some("Jane Austen"))
    ));
    assert!(!BookIdentity::same_work(
        &work("!!!", None),
        &work("???", None)
    ));
}
