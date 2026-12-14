use super::hsm::{AiManager, AiStep, AI_DECISION_PERIOD};
use super::metrics::{select_plan, AiMetrics};
use super::plan::{AiPlan, AiState, AiSub};
use super::AI_TEAM;
use crate::world::Game;
use notmacro_engine::prelude::{Cadence, StateHash};

#[test]
fn plan_scores_prioritise_defence_and_expansion() {
    let quiet = AiMetrics {
        army: 20,
        enemy_army: 150,
        enemy_near_home: false,
    };
    assert_eq!(AiPlan::Expand.score(&quiet), 160);
    assert!(AiPlan::Expand.score(&quiet) > AiPlan::Attack.score(&quiet));

    let threatened = AiMetrics {
        army: 150,
        enemy_army: 150,
        enemy_near_home: true,
    };
    assert!(AiPlan::Defend.score(&threatened) > AiPlan::Expand.score(&threatened));

    let losing = AiMetrics {
        army: 10,
        enemy_army: 150,
        enemy_near_home: true,
    };
    assert!(AiPlan::Retreat.score(&losing) > AiPlan::Defend.score(&losing));
}

#[test]
fn plan_tie_break_is_deterministic() {
    let game = Game::new(1234);
    // Army 200 makes Attack (500 + 200) tie with Defend (700).
    let metrics = AiMetrics {
        army: 200,
        enemy_army: 0,
        enemy_near_home: true,
    };
    assert_eq!(
        AiPlan::Defend.score(&metrics),
        AiPlan::Attack.score(&metrics)
    );
    let first = select_plan(game.sim(), &metrics);
    for _ in 0..8 {
        assert_eq!(select_plan(game.sim(), &metrics), first);
    }
    // A fresh game with the same seed breaks the tie the same way.
    assert_eq!(select_plan(Game::new(1234).sim(), &metrics), first);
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
