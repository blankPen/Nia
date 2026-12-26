use nia_doc::{SessionCommandPayload, transcript_delta::PendingInput};
use nia_proto::{UserInputAnswer, UserInputQuestion, is_approval};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InputPrompt {
    request_id: String,
    questions: Vec<UserInputQuestion>,
    #[serde(skip_serializing_if = "Option::is_none")]
    approval: Option<ApprovalPrompt>,
}

#[derive(Serialize)]
struct ApprovalPrompt {
    title: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    command: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
}

impl From<&PendingInput> for InputPrompt {
    fn from(input: &PendingInput) -> Self {
        let approval = is_approval(&input.questions).then(|| approval_card(&input.questions[0]));
        Self {
            request_id: input.request_id.clone(),
            questions: input.questions.clone(),
            approval,
        }
    }
}

fn approval_card(question: &UserInputQuestion) -> ApprovalPrompt {
    let title = match question.header.as_str() {
        "Approve command" => "Run this command?",
        "Approve file change" => "Make this change?",
        _ => "Allow this?",
    };
    let words = &question.question;
    let note = question
        .note
        .as_deref()
        .filter(|note| !note.trim().is_empty());
    let requested = note
        .and_then(|note| {
            words.strip_suffix(format!(" Auto review flagged this: {note}. Allow it?").as_str())
        })
        .unwrap_or(words);
    let command = (question.header == "Approve command")
        .then_some(requested)
        .and_then(|words| words.split_once('`'))
        .and_then(|(_, rest)| rest.rsplit_once('`'))
        .filter(|(_, tail)| matches!(*tail, "" | ". Allow it?"))
        .map(|(command, _)| command)
        .filter(|command| !command.is_empty())
        .map(str::to_owned);
    let detail = match (command.is_some(), note) {
        (true, Some(note)) => Some(format!("Auto review flagged this: {note}")),
        (true, None) => None,
        (false, Some(note)) if !words.contains(note) => {
            Some(format!("{words}\nAuto review flagged this: {note}"))
        }
        (false, _) => Some(words.clone()),
    };
    ApprovalPrompt {
        title,
        command,
        detail,
    }
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InputResponse {
    Answers { answers: Vec<UserInputAnswer> },
    Dismiss,
    Allow,
    Deny,
}

pub fn command(
    input: &PendingInput,
    response: InputResponse,
) -> Result<SessionCommandPayload, String> {
    let approval = is_approval(&input.questions);
    let answers = match response {
        InputResponse::Allow if approval => vec![approval_answer(&input.questions[0], "Yes")],
        InputResponse::Deny if approval => vec![approval_answer(&input.questions[0], "No")],
        InputResponse::Dismiss if !approval => Vec::new(),
        InputResponse::Answers { answers } if !approval && valid(&input.questions, &answers) => {
            answers
        }
        _ => return Err("This response doesn't match the agent's request".into()),
    };
    Ok(SessionCommandPayload::RespondInput {
        request_id: input.request_id.clone(),
        answers,
    })
}

fn approval_answer(question: &UserInputQuestion, choice: &str) -> UserInputAnswer {
    UserInputAnswer {
        question_id: question.id.clone(),
        labels: vec![choice.into()],
    }
}

fn valid(questions: &[UserInputQuestion], answers: &[UserInputAnswer]) -> bool {
    !questions.is_empty()
        && questions.len() == answers.len()
        && questions.iter().zip(answers).all(|(question, answer)| {
            if answer.question_id != question.id {
                return false;
            }
            match answer.labels.as_slice() {
                [] => false,
                [label] => !label.trim().is_empty(),
                labels => {
                    question.multi_select
                        && labels.iter().all(|label| question.options.contains(label))
                        && labels.iter().collect::<HashSet<_>>().len() == labels.len()
                }
            }
        })
}
