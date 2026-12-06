use super::*;

fn page(host: &str, text: &str) -> Source {
    serde_json::from_value(json!({"id":host, "url":format!("https://{host}/"),
        "retrieved_at":"fixture","text":text,"truncated":false}))
    .unwrap()
}

#[test]
fn survivor_needs_both_kinds_of_evidence_read_by_its_own_investigator() {
    let buyer = "We reconcile split deliveries by hand.";
    let alt = "Partial delivery reconciliation is not included.";
    let mut sources = BTreeMap::from([
        ("a".to_string(), page("buyer.com", buyer)),
        ("b".to_string(), page("vendor.com", alt)),
    ]);
    let mut case = Case {
        lead: Lead {
            thesis: "Split reconciliation".into(),
            buyer: "Inventory clerk".into(),
            falsifier: "Incumbent includes split matching".into(),
        },
        reads: BTreeSet::from(["a".into()]),
        investigations: vec![],
        gap: String::new(),
        decision: None,
    };
    let mut decision = DecisionRecord {
        id: 0,
        status: Status::Keep,
        reason: "Test whether split delivery matching saves clerks a manual step.".into(),
        buyer_evidence: Some(Exhibit {
            source_id: "a".into(),
            quote: buyer.into(),
        }),
        alternative_evidence: Some(Exhibit {
            source_id: "b".into(),
            quote: alt.into(),
        }),
        alternative: Some("Vendor basic".into()),
        demand_test: Some("Ask five clerks for a paid pilot".into()),
    };
    assert!(
        validate(&decision, &case, &sources).is_err(),
        "global cache isn't per-lead proof"
    );
    case.reads.insert("b".into());
    assert!(validate(&decision, &case, &sources).is_ok());
    sources.insert("b".into(), page("www.buyer.com", alt));
    assert!(
        validate(&decision, &case, &sources).is_err(),
        "same host under www"
    );
    sources.insert("b".into(), page("vendor.com", alt));
    decision.alternative_evidence.as_mut().unwrap().quote = "Includes matching".into();
    assert!(
        validate(&decision, &case, &sources).is_err(),
        "invented quote"
    );
    decision.alternative_evidence = None;
    assert!(
        validate(&decision, &case, &sources).is_err(),
        "no competitor evidence"
    );
    decision.buyer_evidence = None;
    decision.status = Status::Drop;
    assert!(
        validate(&decision, &case, &sources).is_err(),
        "absence is not disproof"
    );
    decision.status = Status::Open;
    assert!(validate(&decision, &case, &sources).is_ok());
}
