//! The shared tests notice an adapter that breaks a rule: each flaw here
//! fails the test that covers it.
use super::{
    machines_contract as contract,
    stand_in_cloud::{Flaw, StandInCloud},
};
use std::future::Future;

/// Whether a contract test panics.
async fn fails(test: impl Future<Output = ()> + Send + 'static) -> bool {
    tokio::spawn(test).await.is_err()
}

macro_rules! caught {
    ($($name:ident: $flaw:ident by $case:ident;)*) => {
        $(
            #[tokio::test(start_paused = true)]
            async fn $name() {
                let sound = StandInCloud::new();
                assert!(!fails(async move { contract::$case(&sound).await }).await);
                let flawed = StandInCloud::new().with_flaw(Flaw::$flaw);
                assert!(fails(async move { contract::$case(&flawed).await }).await);
            }
        )*
    };
}
caught! {
    a_machine_made_without_its_label: NoLabel by lost_answers_make_one_machine;
    a_failed_list_answered_as_empty: FailedListIsEmpty by a_failed_read_is_never_an_empty_answer;
    a_failed_list_that_leads_to_a_second_machine: FailedListIsEmpty by lost_answers_make_one_machine;
    a_lost_answer_reported_as_certain: LostIsRefused by a_late_machine_is_swept;
    a_deletion_that_never_happens: NeverDeletes by a_removed_machine_stays_removed;
    a_stop_that_never_happens: NeverStops by every_step_can_be_repeated;
    a_proof_that_is_not_compared: AnyProof by a_machine_is_held_to_its_proof;
    a_snapshot_that_is_not_listed: HidesSnapshots by a_snapshot_is_taken_once;
    a_restored_machine_that_starts_empty: RestoresNothing by a_snapshot_is_taken_once;
    a_list_that_stops_after_a_page: ListsOnePage by every_machine_is_listed;
    a_stopped_machine_that_is_not_listed: HidesStopped by a_key_names_one_machine;
    a_size_that_is_not_given: IgnoresSize by a_machine_is_given_what_was_asked_for;
    a_secret_that_is_shown: ShowsSecrets by a_machine_is_given_what_was_asked_for;
    a_network_rule_that_is_not_enforced: IgnoresNetwork by a_machine_is_given_what_was_asked_for;
    a_connection_to_another_machine: ConnectsElsewhere by a_connection_goes_to_the_machine_asked_for;
    a_held_machine_that_can_be_woken: WakesHeld by a_held_machine_stays_stopped;
    a_held_machine_that_a_late_wake_reaches: WakesHeld by a_late_step_never_undoes_a_move;
    an_ended_move_that_starts_again: ForgetsEnded by a_late_step_never_undoes_a_move;
    a_lifetime_that_is_not_passed_on: IgnoresLifetime by a_machine_is_given_what_was_asked_for;
    a_machine_of_another_template_that_is_admitted: AdmitsAnything by a_machine_that_is_not_what_was_asked_for_is_refused;
    an_unknown_template_that_is_called_known: KnowsEverything by what_a_cloud_cannot_do_is_told_first;
    a_change_reported_as_none: HoldsBeforeRefusing by an_error_that_says_nothing_happened_is_true;
}

#[tokio::test(start_paused = true)]
async fn a_search_that_answers_too_much_reaches_no_other_machine() {
    let loose = StandInCloud::new().with_flaw(Flaw::FindsLoosely);
    contract::other_machines_are_never_touched(&loose).await;
}
