// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! A meter a handed-back turn did not report cannot be known: the turn may
//! have spent all of it, so it is carried as exhausted (0) and kept whole at
//! settlement (R-007; until 2026-12-02 it was carried as granted).

use std::collections::BTreeMap;
use std::time::Duration;

use a2a_protocol_extensions::budget::{Budget, BudgetHandle, BudgetStatus};

use super::ChildBudget;

fn spent(tokens: u64) -> BudgetStatus {
    BudgetStatus::new(
        None,
        BTreeMap::new(),
        BTreeMap::from([("tokens".to_owned(), tokens)]),
    )
}

fn child(parent: &BudgetHandle) -> ChildBudget {
    ChildBudget::new(
        parent
            .grant(&Budget::new().with_meter("tokens", 100).unwrap())
            .unwrap(),
    )
}

fn parent() -> BudgetHandle {
    BudgetHandle::start(
        &Budget::new()
            .with_time(Duration::from_secs(60))
            .with_meter("tokens", 1000)
            .unwrap(),
    )
}

#[tokio::test(start_paused = true)]
async fn an_unreported_turn_leaves_the_meter_exhausted_and_reserved() {
    let parent = parent();
    let mut budget = child(&parent);
    budget.handed_back(None);
    assert_eq!(
        budget.left().meters.get("tokens"),
        Some(&0),
        "the unreported turn may have spent all 100: no second 100"
    );
    budget.settled_with(Some(spent(20)));
    budget.settle();
    assert_eq!(parent.remaining("tokens"), Some(900), "the whole 100 kept");
}

#[tokio::test(start_paused = true)]
async fn reported_turns_are_summed() {
    let parent = parent();
    let mut budget = child(&parent);
    budget.handed_back(Some(&spent(10)));
    budget.handed_back(Some(&spent(15)));
    assert_eq!(budget.left().meters.get("tokens"), Some(&75));
    budget.settled_with(Some(spent(5)));
    budget.settle();
    assert_eq!(parent.remaining("tokens"), Some(970), "charged 10 + 15 + 5");
}

#[tokio::test(start_paused = true)]
async fn time_runs_out_with_the_grant() {
    let parent = parent();
    let budget = ChildBudget::new(
        parent
            .grant(&Budget::new().with_time(Duration::from_secs(2)))
            .unwrap(),
    );
    assert!(!budget.out_of_time());
    tokio::time::advance(Duration::from_secs(2)).await;
    assert!(budget.out_of_time());
    assert_eq!(budget.left().remaining_ms, Some(0));
}

fn two_meters(parent: &BudgetHandle) -> ChildBudget {
    ChildBudget::new(
        parent
            .grant(
                &Budget::new()
                    .with_meter("tokens", 100)
                    .unwrap()
                    .with_meter("calls", 10)
                    .unwrap(),
            )
            .unwrap(),
    )
}

#[tokio::test(start_paused = true)]
async fn a_meter_a_report_leaves_out_is_exhausted_and_the_rest_counted() {
    let parent = BudgetHandle::start(
        &Budget::new()
            .with_meter("tokens", 1000)
            .unwrap()
            .with_meter("calls", 100)
            .unwrap(),
    );
    let mut budget = two_meters(&parent);
    budget.handed_back(Some(&spent(30)));
    let left = budget.left();
    assert_eq!(
        left.meters.get("tokens"),
        Some(&70),
        "100 less the 30 reported"
    );
    assert_eq!(left.meters.get("calls"), Some(&0), "calls went unreported");
    budget.settled_with(Some(BudgetStatus::new(
        None,
        BTreeMap::new(),
        BTreeMap::from([("tokens".to_owned(), 5), ("calls".to_owned(), 1)]),
    )));
    budget.settle();
    assert_eq!(parent.remaining("tokens"), Some(965), "charged 30 + 5");
    assert_eq!(parent.remaining("calls"), Some(90), "the whole 10 kept");
}

#[tokio::test(start_paused = true)]
async fn a_report_after_an_unreported_turn_does_not_restore_the_meter() {
    let parent = parent();
    let mut budget = child(&parent);
    budget.handed_back(Some(&spent(10)));
    budget.handed_back(None);
    budget.handed_back(Some(&spent(5)));
    assert_eq!(budget.left().meters.get("tokens"), Some(&0));
    budget.settled_with(Some(spent(5)));
    budget.settle();
    assert_eq!(parent.remaining("tokens"), Some(900), "the whole 100 kept");
}

/// A turn reporting more than the grant leaves nothing to carry; the parent
/// is charged the reported spend, the overdraft included, as
/// `ChildGrant::settle` documents: what was spent is not hidden.
#[tokio::test(start_paused = true)]
async fn an_overspent_report_leaves_nothing_and_is_charged_as_overdraft() {
    let parent = parent();
    let mut budget = child(&parent);
    budget.handed_back(Some(&spent(150)));
    assert_eq!(budget.left().meters.get("tokens"), Some(&0));
    budget.settled_with(Some(spent(0)));
    budget.settle();
    assert_eq!(
        parent.remaining("tokens"),
        Some(850),
        "charged the 150 reported"
    );
}
