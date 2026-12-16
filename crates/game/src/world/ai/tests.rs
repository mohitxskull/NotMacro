use super::hsm::{AiManager, AiStep, AI_DECISION_PERIOD};
use super::metrics::{select_plan, sort_units_by_stable, AiMetrics};
use super::plan::{AiPlan, AiState, AiSub};
use super::AI_TEAM;
use crate::world::{Game, StableId};
use notmacro_engine::prelude::{Cadence, Ecs, StateHash};

#[test]
fn plan_scores_prioritise_defence_and_expansion() {
    // Realistic 3,000-unit slice: 1,500 units per team.
    let quiet_weak = AiMetrics {
        army: 300,
        enemy_army: 1_500,
        enemy_near_home: false,
    };
    assert!(AiPlan::Expand.score(&quiet_weak) > AiPlan::Attack.score(&quiet_weak));

    let quiet_strong = AiMetrics {
        army: 1_500,
        enemy_army: 1_500,
        enemy_near_home: false,
    };
    assert!(AiPlan::Attack.score(&quiet_strong) > AiPlan::Expand.score(&quiet_strong));

    let threatened = AiMetrics {
        army: 1_500,
        enemy_army: 1_500,
        enemy_near_home: true,
    };
    assert!(AiPlan::Defend.score(&threatened) > AiPlan::Attack.score(&threatened));
    assert!(AiPlan::Defend.score(&threatened) > AiPlan::Expand.score(&threatened));

    let losing = AiMetrics {
        army: 300,
        enemy_army: 1_500,
        enemy_near_home: true,
    };
    assert!(AiPlan::Retreat.score(&losing) > AiPlan::Defend.score(&losing));
}

#[test]
fn plan_scores_follow_the_army_scale() {
    // The same army-to-slice ratios must decide the same way at the old
    // 300-unit ladder and at the shipped 3,000-unit one: no absolute count.
    for scale in [150, 1_500] {
        let strong = AiMetrics {
            army: scale * 3 / 4,
            enemy_army: scale,
            enemy_near_home: false,
        };
        assert!(
            AiPlan::Attack.score(&strong) > AiPlan::Expand.score(&strong),
            "strong at scale {scale}"
        );

        let weak = AiMetrics {
            army: scale / 5,
            enemy_army: scale,
            enemy_near_home: false,
        };
        assert!(
            AiPlan::Expand.score(&weak) > AiPlan::Attack.score(&weak),
            "weak at scale {scale}"
        );
    }
}

#[test]
fn plan_score_bands_never_tie_at_the_top() {
    // The bands are disjoint by construction, so select_plan's keyed tie-break
    // is defensive. Pin that across the plausible metric range: a future
    // scoring change that reintroduces a top tie would also silently make the
    // plan depend on the RNG stream.
    for army in [0, 1, 2, 10, 100, 500, 1_000, 1_500, 3_000] {
        for enemy_army in [0, 1, 2, 500, 1_500, 3_000] {
            for enemy_near_home in [false, true] {
                let metrics = AiMetrics {
                    army,
                    enemy_army,
                    enemy_near_home,
                };
                let mut scores: Vec<i32> = AiPlan::ALL
                    .iter()
                    .map(|plan| plan.score(&metrics))
                    .collect();
                scores.sort_unstable();
                let top = *scores.last().expect("four plans");
                assert_eq!(
                    scores.iter().filter(|score| **score == top).count(),
                    1,
                    "top score {top} ties for army {army}, enemy {enemy_army}, \
                     near home {enemy_near_home}"
                );
            }
        }
    }
}

#[test]
fn plan_selection_is_deterministic() {
    let game = Game::new(1234);
    // Under threat Defend strictly outranks Attack, so no RNG tie-break is
    // involved and the choice is stable by construction.
    let metrics = AiMetrics {
        army: 1_500,
        enemy_army: 1_500,
        enemy_near_home: true,
    };
    assert!(AiPlan::Defend.score(&metrics) > AiPlan::Attack.score(&metrics));
    let first = select_plan(game.sim(), &metrics);
    assert_eq!(first, AiPlan::Defend);
    for _ in 0..8 {
        assert_eq!(select_plan(game.sim(), &metrics), first);
    }
    // A fresh game with the same seed decides the same way.
    assert_eq!(select_plan(Game::new(1234).sim(), &metrics), first);
}

#[test]
fn mass_order_sorts_by_stable_id_not_handle() {
    let mut ecs = Ecs::new();
    // Runtime handles increase with spawn order, stable ids do not.
    let first = ecs.spawn((StableId::new(9),));
    let second = ecs.spawn((StableId::new(1),));
    let third = ecs.spawn((StableId::new(5),));
    let mut units = vec![first, second, third];
    sort_units_by_stable(&ecs, &mut units);
    let ids: Vec<u64> = units
        .iter()
        .map(|entity| ecs.get::<StableId>(*entity).expect("stable id").get())
        .collect();
    assert_eq!(ids, vec![1, 5, 9]);
}

#[test]
fn hsm_bubbles_from_state_to_sub_to_plan() {
    // Resume transitions: a state advances within its sub, then the sub
    // advances within its plan, then the plan is exhausted.
    assert_eq!(AiSub::MoveTo.next_state(AiState::Move), Some(AiState::Wait));
    assert_eq!(AiSub::MoveTo.next_state(AiState::Wait), None);
    assert_eq!(
        AiSub::QueueUnits.next_state(AiState::Produce),
        Some(AiState::Wait)
    );
    assert_eq!(
        AiPlan::Attack.next_sub(AiSub::QueueUnits),
        Some(AiSub::MoveTo)
    );
    assert_eq!(AiPlan::Attack.next_sub(AiSub::MoveTo), None);

    // Runtime: the stack stays a valid Plan/Sub/Leaf triad, and a full plan
    // cycle runs QueueUnits then MoveTo before starting over.
    let mut game = Game::new(7);
    let mut ai = AiManager::new(AI_TEAM);
    ai.force_plan(AiPlan::Attack);

    let mut subs = Vec::new();
    for _ in 0..24 {
        ai.update(&mut game);
        assert_eq!(ai.stack.len(), 3);
        match ai.stack[0] {
            AiStep::Plan { sub, .. } => subs.push(sub),
            _ => panic!("the outermost frame must be a plan"),
        }
        assert!(matches!(ai.stack[1], AiStep::Sub { .. }));
        assert!(matches!(ai.stack[2], AiStep::Leaf { .. }));
    }
    assert!(subs
        .windows(2)
        .any(|pair| pair == [AiSub::QueueUnits, AiSub::MoveTo]));
    assert!(subs
        .windows(2)
        .any(|pair| pair == [AiSub::MoveTo, AiSub::QueueUnits]));
}

#[test]
fn wait_leaf_lasts_the_documented_number_of_cycles() {
    let mut game = Game::new(5);
    let mut ai = AiManager::new(AI_TEAM);
    // A lone Sub/Leaf pair, so the stack's first frame identifies the original
    // Wait: once it is gone, a fresh plan starts with a Plan frame.
    ai.stack.push(AiStep::Sub {
        sub: AiSub::MoveTo,
        state: AiState::Wait,
    });
    ai.stack.push(AiStep::Leaf {
        state: AiState::Wait,
        timer: AiState::Wait.timer(),
    });

    let cycles = AiState::Wait.timer();
    for remaining in (1..cycles).rev() {
        ai.update(&mut game);
        assert!(
            matches!(
                ai.stack.last(),
                Some(AiStep::Leaf {
                    state: AiState::Wait,
                    timer,
                }) if *timer == remaining
            ),
            "after {} cycles the Wait leaf must have {remaining} cycles left",
            cycles - remaining
        );
    }
    ai.update(&mut game);
    assert!(
        matches!(ai.stack.first(), Some(AiStep::Plan { .. })),
        "the Wait leaf must finish on cycle {cycles}, not one later"
    );
}

#[test]
fn cadence_is_staggered_and_deterministic() {
    let ai = AiManager::new(AI_TEAM);
    let cadence = Cadence::new(AI_DECISION_PERIOD);
    let due: Vec<u64> = (0..120).filter(|&tick| ai.is_due(tick)).collect();
    assert_eq!(due, vec![29, 59, 89, 119]);
    for tick in 0..120 {
        assert_eq!(ai.is_due(tick), cadence.is_due(tick, AI_TEAM as u64));
    }
    // Not every tick runs the AI: cost is spread across the period.
    assert!(due.len() < 120);
}

#[test]
fn split_world_update_matches_public_update() {
    let mut direct = Game::new(0xBEE5);
    let mut split = Game::new(0xBEE5);
    for _ in 0..90 {
        direct.tick();
        split.tick();
    }
    let mut ai_direct = AiManager::new(AI_TEAM);
    let mut ai_split = AiManager::new(AI_TEAM);

    let state_direct = ai_direct.update(&mut direct);
    let state_split = {
        let mut world = split.ai_world();
        ai_split.update_world(&mut world)
    };

    assert_eq!(state_direct, state_split);
    assert_eq!(ai_direct.stack, ai_split.stack);
    assert_eq!(direct.checksum(), split.checksum());
}

#[test]
fn same_seed_ai_state_is_identical() {
    let mut a = Game::new(0xA11CE);
    let mut b = Game::new(0xA11CE);
    for _ in 0..400 {
        a.tick();
        b.tick();
    }
    let mut hash_a = StateHash::new();
    a.ai.hash_into(&mut hash_a);
    let mut hash_b = StateHash::new();
    b.ai.hash_into(&mut hash_b);
    assert_eq!(hash_a.finish(), hash_b.finish());
    assert_eq!(a.checksum(), b.checksum());
    assert!(!a.ai.stack.is_empty(), "AI never made a decision");
}
