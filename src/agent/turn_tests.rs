use super::*;
use crate::ai::provider::{BoxStream, StreamResult};
use std::collections::VecDeque;
use std::sync::Mutex;

struct ScriptedProvider(Mutex<VecDeque<Vec<StreamResult>>>);

#[async_trait::async_trait]
impl Provider for ScriptedProvider {
    fn name(&self) -> &str {
        "test"
    }
    fn api_key_env_var(&self) -> &str {
        "PATH"
    }
    fn base_url(&self) -> &str {
        ""
    }

    async fn chat(&self, _: &str, _: ChatRequest) -> ProviderResult<AssistantMessage> {
        panic!("unexpected non-streaming request")
    }

    async fn chat_stream(&self, _: &str, _: ChatRequest) -> ProviderResult<BoxStream> {
        let reply = self
            .0
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected replay");
        Ok(Box::pin(futures::stream::iter(reply)))
    }
}

fn agent(replies: Vec<Vec<StreamResult>>) -> AgentLoop {
    AgentLoop::new(
        Arc::new(ScriptedProvider(Mutex::new(replies.into()))),
        AgentState::new("test".into(), "test".into()),
    )
    .with_exit_gates(false)
    .with_goal_verify(false)
}

fn text(value: &str) -> StreamResult {
    Ok(StreamDelta {
        content_index: 0,
        r#type: DeltaType::Text { text: value.into() },
    })
}

#[tokio::test]
async fn partial_stream_is_not_replayed_or_reported_as_done() {
    let mut agent = agent(vec![vec![text("partial"), Err(ProviderError::Timeout)]]);
    let mut events = Vec::new();
    let result = agent.run("hi", &mut |ev| events.push(ev)).await;
    assert!(result.is_err());
    assert!(matches!(events.last(), Some(AgentEvent::Error { .. })));
    assert!(!events.iter().any(|ev| matches!(ev, AgentEvent::Done)));
    assert_eq!(agent.state().messages.len(), 1);
}

#[tokio::test]
async fn retry_budget_ends_in_one_error_without_synthetic_prompts() {
    let mut agent = agent(vec![vec![Err(ProviderError::RateLimited(0.001))]; 3]);
    let mut errors = 0;
    let result = agent
        .run("hi", &mut |event| match event {
            AgentEvent::Done | AgentEvent::Aborted => panic!("incorrect terminal event"),
            AgentEvent::Error { .. } => errors += 1,
            _ => {}
        })
        .await;
    assert!(result.is_err());
    assert_eq!(errors, 1);
    assert_eq!(agent.state().messages.len(), 1);
}

#[tokio::test]
async fn steering_during_final_text_is_consumed_in_this_turn() {
    let mut agent = agent(vec![vec![text("first")], vec![text("second")]]);
    let steer = agent.steer_queue();
    let mut done = 0;
    agent
        .run("hi", &mut |ev| match ev {
            AgentEvent::TextDelta { text } if text == "first" => steer.push("follow up".into()),
            AgentEvent::Done => done += 1,
            _ => {}
        })
        .await
        .unwrap();
    assert_eq!(done, 1);
    assert_eq!(agent.state().messages.len(), 4);
    assert!(steer.drain().is_empty());
}

#[tokio::test]
async fn cancelling_backoff_finishes_once_and_allows_another_turn() {
    let mut agent = agent(vec![vec![Err(ProviderError::Timeout)], vec![text("ok")]]);
    let abort = agent.abort_flag();
    let mut outcomes = Vec::new();
    for prompt in ["hi", "again"] {
        agent
            .run(prompt, &mut |ev| match ev {
                AgentEvent::Status { message } if message.contains("retry") => abort.abort(),
                AgentEvent::Aborted => outcomes.push("stopped"),
                AgentEvent::Done => outcomes.push("done"),
                _ => {}
            })
            .await
            .unwrap();
    }
    assert_eq!(outcomes, ["stopped", "done"]);
}
