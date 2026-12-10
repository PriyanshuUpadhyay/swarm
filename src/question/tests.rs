use super::*;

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
