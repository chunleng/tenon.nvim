use super::{Choreo, GotoMove, Instruction, Move, MoveGotoInstruction};

pub fn choreo() -> Choreo {
    Choreo {
        id: "implement_code_together".to_string(),
        title: "Implement Code Together".to_string(),
        moves: vec![
            Move {
                title: "Listen for Next Goal".to_string(),
                instruction: Instruction::Text(
                    include_str!("../../../markdown/choreo/implement_code_together/1_listen.md").into(),
                ),
                goto_instructions: vec![
                    MoveGotoInstruction {
                        to: GotoMove::EndChoreo,
                        condition: Some("user says stop".to_string()),
                        output_to_choreo_memory: None,
                    },
                    MoveGotoInstruction {
                        to: GotoMove::Next,
                        condition: Some("the user confirmed the latest goal preview".to_string()),
                        output_to_choreo_memory: Some("goal".to_string()),
                    },
                ],
            },
            Move {
                title: "Prepare Test".to_string(),
                instruction: Instruction::Text(
                    include_str!("../../../markdown/choreo/implement_code_together/2_prepare_test.md").into(),
                ),
                goto_instructions: vec![
                    MoveGotoInstruction {
                        to: GotoMove::Next,
                        condition: Some(
                                "the goal is not test-only, and the user confirmed the tests, told to \
                                 skip them, or stated no test is needed"
                                    .to_string(),
                        ),
                        output_to_choreo_memory: None,
                    },
                    MoveGotoInstruction {
                        to: GotoMove::Move(1),
                        condition: Some(
                                "the user's reply changes the goal, OR the user's answer to a test \
                                 verification finding leaves nothing to implement, OR the goal is \
                                 test-only and the user confirmed the tests, told to skip them, or \
                                 stated no test is needed"
                                    .to_string(),
                        ),
                        output_to_choreo_memory: None,
                    },
                ],
            },
            Move {
                title: "Implement".to_string(),
                instruction: Instruction::Text(
                    include_str!("../../../markdown/choreo/implement_code_together/3_implement.md").into(),
                ),
                goto_instructions: vec![MoveGotoInstruction {
                    to: GotoMove::Move(1),
                    condition: Some("the user confirmed the implementation".to_string()),
                    output_to_choreo_memory: None,
                }],
            },
        ],
        description: "Use when making changes to code. possible keywords: implement, rename, refactor, fix, move, extract, add, update, change, delete".to_string(),
    }
}
