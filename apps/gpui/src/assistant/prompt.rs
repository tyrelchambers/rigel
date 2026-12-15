//! The assistant's system prompt. `assets/prompts/system.txt` is generated from
//! `apps/server/src/systemPrompt.ts` (with no context, fan-out or SSH hosts),
//! so both apps teach the model the same action/question/alert contract:
//!
//!   bun -e 'import {systemPrompt} from "./apps/server/src/systemPrompt.ts";
//!           await Bun.write("apps/gpui/assets/prompts/system.txt", systemPrompt(null, [], []))'

const BASE: &str = include_str!("../../assets/prompts/system.txt");
const NO_CONTEXT: &str = "No specific kubectl context is selected — use the user's current-context.";

pub fn system_prompt(context: Option<&str>) -> String {
    match context {
        None => BASE.to_string(),
        Some(ctx) => BASE.replacen(
            NO_CONTEXT,
            &format!("Active kubectl context: `{ctx}`. Always pass `--context {ctx}` to kubectl so commands hit the right cluster."),
            1,
        ),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn context_line_is_swapped_in() {
        assert!(super::BASE.contains(super::NO_CONTEXT));
        let p = super::system_prompt(Some("prod"));
        assert!(p.contains("Active kubectl context: `prod`") && !p.contains(super::NO_CONTEXT));
    }
}
