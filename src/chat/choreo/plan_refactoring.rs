use super::{Choreo, GotoMove, Instruction, Move, MoveGotoInstruction};

pub fn choreo() -> Choreo {
    Choreo {
        id: "plan_refactoring".to_string(),
        title: "Plan Refactoring".to_string(),
        moves: vec![
            Move {
                title: "Set Goal".to_string(),
                instruction: Instruction::Text(
                    include_str!("../../../markdown/choreo/plan_refactoring/1_set_goal.md").into(),
                ),
                goto_instructions: vec![MoveGotoInstruction {
                    to: GotoMove::Next,
                    condition: None,
                    output_to_choreo_memory: Some("constraints".to_string()),
                }],
            },
            Move {
                title: "Plan".to_string(),
                instruction: Instruction::Text(
                    include_str!("../../../markdown/choreo/plan_refactoring/2_plan.md").into(),
                ),
                goto_instructions: vec![],
            },
            Move {
                title: "Prune".to_string(),
                instruction: Instruction::Text(
                    include_str!("../../../markdown/choreo/plan_refactoring/3_prune.md").into(),
                ),
                goto_instructions: vec![],
            },
            Move {
                title: "Verify".to_string(),
                instruction: Instruction::Text(
                    include_str!("../../../markdown/choreo/plan_refactoring/4_verify.md").into(),
                ),
                goto_instructions: vec![MoveGotoInstruction {
                    to: GotoMove::Move(2),
                    condition: Some("verification failed".to_string()),
                    output_to_choreo_memory: None,
                }],
            },
        ],
        description: "Plans code refactoring, does not execute code changes".to_string(),
    }
}
