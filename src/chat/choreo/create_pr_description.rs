use super::{Choreo, Instruction, Move};

pub fn choreo() -> Choreo {
    Choreo {
        id: "create_pr_description".to_string(),
        title: "Create PR Description".to_string(),
        moves: vec![
            Move {
                title: "Gather Diff".to_string(),
                instruction: Instruction::Text(
                    include_str!("../../../markdown/choreo/create_pr_description/1_gather_diff.md")
                        .into(),
                ),
                goto_instructions: vec![],
            },
            Move {
                title: "Analyze Changes".to_string(),
                instruction: Instruction::Text(
                    include_str!(
                        "../../../markdown/choreo/create_pr_description/2_analyze_changes.md"
                    )
                    .into(),
                ),
                goto_instructions: vec![],
            },
            Move {
                title: "Generate Title & Description".to_string(),
                instruction: Instruction::Text(
                    include_str!("../../../markdown/choreo/create_pr_description/3_generate.md")
                        .into(),
                ),
                goto_instructions: vec![],
            },
        ],
        description: "Generates a PR title and description from code changes".to_string(),
    }
}
