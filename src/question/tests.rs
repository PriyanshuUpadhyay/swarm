use super::*;

#[test]
fn replacing_a_pane_retires_its_questions_even_while_the_caller_lives() {
    use crate::store;

    let root = crate::paths::scratch("question-replacement").unwrap();
    let db = store::open(&root.join("swarm.db")).unwrap();
    let session = store::create_session(&db, store::TalkMode::Lane, &root, None, None).unwrap();
    let agent = "worker";
    store::add_agent(&db, &session, agent, "code").unwrap();
    let ask = |pane: &str| {
        let items = parse_questions_args(&json!({"question":"Ready?", "choices":["Yes"]})).unwrap();
        add_request(&db, &root, &session, agent, Some(pane.into()), items)
    };

    // The first pane can ask before spawn returns. An answer can race retirement, too.
    let old = ask("%1").unwrap();
    store::set_pane(&db, &session, agent, "%1").unwrap();
    assert_eq!(active_by_agent(&root, &session).unwrap()[agent].id, old.id);
    let answered = ask("%1").unwrap();
    answer_single_text(&db, &root, &session, agent, &answered.id, "private").unwrap();

    store::set_pane(&db, &session, agent, "%2").unwrap();
    assert!(active_by_agent(&root, &session).unwrap().is_empty());
    assert!(answer_single_choice(&db, &root, &session, agent, &old.id, 0).is_err());
    assert!(poll_request(&db, &root, &session, &old).is_err());
    assert!(poll_request(&db, &root, &session, &answered).is_err());

    let current = ask("%2").unwrap();
    assert!(ask("%1").is_err());
    cancel_for_pane(&root, &session, agent, "%1").unwrap();
    assert_eq!(
        active_by_agent(&root, &session).unwrap()[agent].id,
        current.id
    );
    answer_single_choice(&db, &root, &session, agent, &current.id, 0).unwrap();
    assert!(matches!(
        poll_request(&db, &root, &session, &current).unwrap(),
        QuestionPoll::Answered(_)
    ));
    drop(db);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn parses_multi_question_mcq_free_text_and_shorthand() {
    let args = json!({
        "questions": [
            {
                "question": "Which scope?",
                "header": "Scope",
                "options": [
                    {"label": "All CLIs", "description": "AGY, Claude, Codex, Pi"},
                    "AGY only"
                ]
            },
            {
                "question": "Pick features",
                "multi_select": true,
                "options": [{"label": "Tabs"}, {"label": "Typing"}]
            },
            {
                "question": "Any extra notes?"
            }
        ]
    });

    let items = parse_questions_args(&args).unwrap();
    assert_eq!(items.len(), 3);
    assert_eq!(items[0].header, "Scope");
    assert_eq!(items[0].options.len(), 2);
    assert_eq!(items[0].options[0].description, "AGY, Claude, Codex, Pi");
    assert_eq!(items[0].options[1].label, "AGY only");
    assert!(items[1].multi_select);
    assert!(items[2].options.is_empty());
    assert!(!items[2].multi_select);

    let short =
        parse_questions_args(&json!({"question": "Ready?", "choices": ["Yes", "No"]})).unwrap();
    assert_eq!(short.len(), 1);
    assert_eq!(short[0].options.len(), 2);
}

#[test]
fn rejects_empty_duplicate_or_too_many_questions() {
    assert!(parse_questions_args(&json!({"questions": []})).is_err());
    assert!(
        parse_questions_args(&json!({
            "questions": [{"question": "Q", "options": ["A", "A"]}]
        }))
        .is_err()
    );
    let too_many: Vec<Value> = (0..=MAX_QUESTIONS)
        .map(|i| json!({"question": format!("Q{i}")}))
        .collect();
    assert!(parse_questions_args(&json!({"questions": too_many})).is_err());
}

#[test]
fn validates_and_formats_batch_answers_and_roundtrips_json() {
    let items = parse_questions_args(&json!({
        "questions": [
            {"question": "Pick one", "options": ["A", "B"]},
            {"question": "Pick many", "multi_select": true, "options": ["X", "Y"]},
            {"question": "Free text"}
        ]
    }))
    .unwrap();

    let good = QuestionBatchAnswer {
        answers: vec![
            QuestionAnswer {
                selected: vec!["A".into()],
                text: String::new(),
            },
            QuestionAnswer {
                selected: vec!["X".into(), "Y".into()],
                text: "plus Z".into(),
            },
            QuestionAnswer {
                selected: Vec::new(),
                text: "custom".into(),
            },
        ],
    };

    assert!(validate_batch_answer(&items, &good).is_ok());

    let formatted = format_answers_json(&items, &good.answers);
    let parsed = parse_answers_json(&formatted.to_string()).unwrap();
    assert_eq!(
        parsed,
        vec![
            ("Pick one".into(), "A".into()),
            ("Pick many".into(), "X, Y — plus Z".into()),
            ("Free text".into(), "custom".into()),
        ]
    );

    let bad_single = QuestionBatchAnswer {
        answers: vec![
            QuestionAnswer {
                selected: vec!["A".into(), "B".into()],
                text: String::new(),
            },
            good.answers[1].clone(),
            good.answers[2].clone(),
        ],
    };
    assert!(validate_batch_answer(&items, &bad_single).is_err());

    let empty_answer = QuestionBatchAnswer {
        answers: vec![
            QuestionAnswer {
                selected: Vec::new(),
                text: "   ".into(),
            },
            good.answers[1].clone(),
            good.answers[2].clone(),
        ],
    };
    assert!(validate_batch_answer(&items, &empty_answer).is_err());

    let unknown_opt = QuestionBatchAnswer {
        answers: vec![
            QuestionAnswer {
                selected: vec!["Nope".into()],
                text: String::new(),
            },
            good.answers[1].clone(),
            good.answers[2].clone(),
        ],
    };
    assert!(validate_batch_answer(&items, &unknown_opt).is_err());

    let repeated_opt = QuestionBatchAnswer {
        answers: vec![
            good.answers[0].clone(),
            QuestionAnswer {
                selected: vec!["X".into(), "X".into()],
                text: String::new(),
            },
            good.answers[2].clone(),
        ],
    };
    assert!(validate_batch_answer(&items, &repeated_opt).is_err());

    let short_batch = QuestionBatchAnswer {
        answers: vec![good.answers[0].clone()],
    };
    assert!(validate_batch_answer(&items, &short_batch).is_err());

    let spaced = parse_questions_args(&json!({
        "question": "Q",
        "header": "Scope\rAuth",
        "options": ["a\u{000c}b"]
    }))
    .unwrap();
    assert_eq!(spaced[0].header, "Scope Auth");
    assert_eq!(spaced[0].options[0].label, "a b");
}
