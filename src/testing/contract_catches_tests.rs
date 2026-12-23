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
}
