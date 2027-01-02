use super::*;

async fn said_by(body: &str) -> Vec<String> {
    let script = format!("workflow('w', {{steps = {{'a'}}}}, function()\n{body}\nend)");
    let (mut playing, mut moved) = Playing::start(&script, "", None).await.unwrap_or_else(|why| panic!("{why}"));
    let mut said = Vec::new();
    while moved.ended.is_none() {
        let Some(Said::Called(called)) = moved.said.pop() else { panic!("it asked for nothing") };
        let Called { at, call: Call::Say(text), .. } = *called else { panic!("it asked for {called:?}") };
        said.push(text);
        moved = playing.answer(at, Answer::Done).await;
    }
    assert_eq!(moved.ended, Some(Ending::Finished { result: None, values: None }));
    said
}

/// Anything more, as a clock or a random number, would differ as a run goes on after a restart, and the script would
/// then do again what it had done, or something else.
#[tokio::test]
async fn a_script_reaches_nothing_but_plain_values_and_what_is_recorded() {
    let reached = said_by(
        r#"
        local function names(of)
          local found = {}
          for name in pairs(of) do found[#found + 1] = name end
          say(table.concat(found, " "))
        end
        names(_G)
        for _, library in ipairs{"math", "string", "table", "utf8"} do names(_G[library]) end
        say(tostring({}) .. string.format(" %s ", print) .. tostring(say))
        "#,
    )
    .await;

    let expected = [
        "_G _VERSION agent ask assert error getmetatable ipairs math next pairs parallel pcall rawequal rawget rawlen rawset read \
         run run_workflow say select setmetatable step stop string table tonumber tostring type utf8 workflow xpcall",
        "abs acos asin atan atan2 ceil cos cosh deg exp floor fmod frexp huge ldexp log log10 max maxinteger min \
         mininteger modf pi pow rad sin sinh sqrt tan tanh tointeger type ult",
        "byte char find format gmatch gsub len lower match pack packsize rep reverse sub unpack upper",
        "concat insert move pack remove sort unpack",
        "char charpattern codepoint codes len offset",
        "table nil function",
    ];
    assert_eq!(reached, expected);
}
