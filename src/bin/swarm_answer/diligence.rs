//! A recommendation needs an investigation record, not just a persuasive draft.
use super::*;

pub(super) fn explicit_opportunity_goal(goal: &str) -> bool {
    let words = goal.to_lowercase();
    ["startup", "start-up", "business", "market"]
        .iter()
        .any(|noun| words.contains(noun))
        && ["idea", "opportunit", "opening", "unmet need"]
            .iter()
            .any(|intent| words.contains(intent))
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Lead {
    thesis: String,
    buyer: String,
    falsifier: String,
}

#[derive(Deserialize)]
struct Shortlist {
    leads: Vec<Lead>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Exhibit {
    source_id: String,
    quote: String,
}

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Status {
    Keep,
    Drop,
    Open,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct DecisionRecord {
    id: usize,
    status: Status,
    reason: String,
    buyer_evidence: Option<Exhibit>,
    alternative_evidence: Option<Exhibit>,
    alternative: Option<String>,
    demand_test: Option<String>,
}

#[derive(Serialize)]
struct Case {
    lead: Lead,
    reads: BTreeSet<String>,
    investigations: Vec<Value>,
    gap: String,
    decision: Option<DecisionRecord>,
}

fn validate(d: &DecisionRecord, case: &Case, sources: &BTreeMap<String, Source>) -> Result<()> {
    if !valid_text(&d.reason, 1200) {
        return Err("Provide a specific reason or an answerable evidence gap.".into());
    }
    for e in [&d.buyer_evidence, &d.alternative_evidence]
        .into_iter()
        .flatten()
    {
        if !case.reads.contains(&e.source_id)
            || !(8..=600).contains(&e.quote.trim().len())
            || !sources
                .get(&e.source_id)
                .is_some_and(|s| s.text.contains(&e.quote))
        {
            return Err("A cited quote was not found on a page fetched by this lead's investigator. Fetch the originating page and check its exact text.".into());
        }
    }
    match d.status {
        Status::Keep => {
            let (Some(b), Some(a)) = (&d.buyer_evidence, &d.alternative_evidence) else {
                return Err("Find direct buyer/workaround evidence AND independent evidence about the strongest existing alternative.".into());
            };
            let host = |e: &Exhibit| {
                reqwest::Url::parse(&sources[&e.source_id].url)
                    .ok()
                    .and_then(|url| {
                        url.domain()
                            .map(|h| h.trim_start_matches("www.").to_string())
                    })
            };
            if host(b) == host(a) || !named(&d.alternative) || !named(&d.demand_test) {
                return Err("Identify a named alternative, a distinct publisher for buyer evidence, and a concrete demand test.".into());
            }
        }
        Status::Drop if d.alternative_evidence.is_none() && d.buyer_evidence.is_none() => {
            return Err(
                "Lack of evidence is not disproof. Fetch counterevidence or keep the lead open."
                    .into(),
            );
        }
        _ => {}
    }
    Ok(())
}

fn named(text: &Option<String>) -> bool {
    text.as_ref().is_some_and(|v| valid_text(v, 800))
}

#[cfg(test)]
mod checks;

fn output(cases: &[Case], sources: &BTreeMap<String, Source>) -> String {
    let mut answer = String::from("# Opportunity assessment\n");
    for (status, label) in [
        (Status::Keep, "Leads worth testing"),
        (Status::Drop, "Leads ruled out"),
        (Status::Open, "Unverified leads"),
    ] {
        answer.push_str(&format!("\n## {label}\n"));
        let mut count = 0;
        for c in cases {
            let decision = c.decision.as_ref();
            if decision.map_or(&Status::Open, |d| &d.status) != &status {
                continue;
            }
            count += 1;
            answer.push_str(&format!(
                "\n**{}** (buyer: {})\n\n",
                c.lead.thesis, c.lead.buyer
            ));
            if let Some(d) = decision {
                answer.push_str(&format!("{}\n", d.reason));
                if let Some(alt) = &d.alternative {
                    answer.push_str(&format!("\nExisting alternative: {alt}\n"));
                }
                for (label, e) in [
                    ("Buyer evidence", &d.buyer_evidence),
                    ("Alternative evidence", &d.alternative_evidence),
                ] {
                    if let Some(e) = e {
                        answer.push_str(&format!(
                            "\n{label}: “{}” [source](<{}>)\n",
                            e.quote, sources[&e.source_id].url
                        ));
                    }
                }
                if status == Status::Keep {
                    answer.push_str(&format!(
                        "\nDemand test: {}\n",
                        d.demand_test.as_deref().unwrap_or_default()
                    ));
                }
            } else {
                answer.push_str(&format!("{}\n", c.gap));
            }
        }
        if count == 0 {
            answer.push_str("\nNone supported by this investigation.\n");
        }
    }
    answer
}

pub(super) async fn assess(
    args: &Args,
    provider: Arc<dyn Provider>,
    web: &Arc<Coordinator>,
    credits: &mut u32,
    discovery: &[Value],
    discovery_count: u32,
) -> Result<String> {
    let path = args.evidence.as_deref().expect("answer evidence required");
    let mut cases = Vec::<Case>::new();
    let mut sources = web.evidence().await;
    let mut waves =
        vec![json!({"phase":"discovery","workers":discovery_count,"handoffs":discovery})];
    let mut feedback = String::new();
    let mut accepted = false;
    // One extraction call, at least one worker call per lead, adjudication, final review.
    let limit = args.attempts.min(12).min(credits.saturating_sub(2) / 2);
    if limit > 0 {
        let previews: Vec<_> = sources
            .iter()
            .map(|(id, s)| json!({"id":id,"url":s.url,"excerpt":shorten(&s.text,1200)}))
            .collect();
        let list: Result<Shortlist> = structured(args, provider.as_ref(), credits, "lead-discovery",
            r#"Extract distinct, falsifiable market openings to investigate, NOT recommendations. Use concrete buyer workflows and current workarounds; avoid broad sectors. Choose the number justified by distinct leads and investigation capacity, up to the supplied maximum. Identify what would kill each thesis. Return {"leads":[{"thesis":"narrow opening","buyer":"specific buyer","falsifier":"observable counterexample"}]}."#,
            &json!({"goal":args.prompt,"requirements":args.accept,"discovery":discovery,"sources":previews,"maximum":limit})).await;
        let mut unique = BTreeSet::new();
        match list {
            Ok(list) if list.leads.len() <= limit as usize => {
                for lead in list.leads {
                    if [&lead.thesis, &lead.buyer, &lead.falsifier]
                        .iter()
                        .all(|s| valid_text(s, 600))
                        && unique.insert(lead.thesis.trim().to_lowercase())
                    {
                        cases.push(Case {
                            lead,
                            reads: BTreeSet::new(),
                            investigations: vec![],
                            gap: "Not yet investigated.".into(),
                            decision: None,
                        });
                    }
                }
                if cases.is_empty() {
                    feedback = "Discovery produced no testable leads.".into();
                }
            }
            Ok(_) => feedback = "More leads proposed than can be investigated.".into(),
            Err(e) => feedback = e,
        }
    } else {
        feedback = "Not enough calls remain to challenge a lead.".into();
    }

    for wave in 1..=MAX_ROUNDS {
        let open: Vec<_> = cases
            .iter()
            .enumerate()
            .filter(|(_, c)| c.decision.as_ref().is_none_or(|d| d.status == Status::Open))
            .map(|(id, _)| id)
            .collect();
        if open.is_empty() || *credits < 3 {
            break;
        }
        let batch: Vec<_> = open
            .into_iter()
            .take(((*credits - 1) / 2) as usize)
            .collect();
        let reserved = batch.len() as u32;
        let extra = (*credits - 2 * reserved - 1).min(reserved * 5);
        let shared = Arc::new(AtomicU32::new(extra));
        let first = Arc::new(AtomicU32::new(0));
        eprintln!(
            "goal: challenge wave {wave}, {} lead-specific investigators ({} slots)",
            batch.len(),
            args.concurrency
        );
        let tasks = batch.iter().map(|&id| {
            let budget: Arc<dyn Provider> = Arc::new(Budget{provider:provider.clone(),shared:shared.clone(),used:AtomicU32::new(0),first_calls:first.clone(),output_tokens:args.output_tokens});
            let view = web.worker_view();
            let c = &cases[id];
            let brief = json!({"goal":args.prompt,"requirements":args.accept,"lead":c.lead,"open_question":c.gap,
                "prior_investigation":c.investigations,
                "assignment":"Try to kill or narrow this ONE thesis. Search for the strongest incumbent or substitute, including manual work. Fetch its pricing or workflow documentation. Separately fetch first-hand buyer complaints, procurement requirements or evidence of a costly workaround. Test whether the buyer would switch, not just whether the market is growing. Look for conflicting evidence. Return exact quotes with source IDs, a disposition and any missing proof. Do not use investment news as buyer evidence."}).to_string();
            async move {
                let handoff = work(args,budget,Some(&view),brief).await;
                (id,view.reads().await,handoff)
            }
        });
        let results = stream::iter(tasks)
            .buffer_unordered(args.concurrency as usize)
            .collect::<Vec<_>>()
            .await;
        *credits -= first.load(Ordering::Relaxed) + extra - shared.load(Ordering::Relaxed);
        for (id, reads, handoff) in results {
            cases[id]
                .investigations
                .push(json!({"wave":wave,"pages_read":reads,"handoff":handoff}));
            cases[id].reads.extend(reads);
        }
        waves.push(json!({"phase":"challenge","wave":wave,"worker_lead_ids":batch}));
        sources = web.evidence().await;
        // Adjudicate independently. A malformed response about one thesis must
        // never throw away the other investigators' evidence or decisions.
        for &id in &batch {
            let c = &cases[id];
            let pages: Vec<_> = c
                .reads
                .iter()
                .map(|key| {
                    let p = &sources[key];
                    json!({"id":key,"url":p.url,"text":shorten(&p.text,6000)})
                })
                .collect();
            let input = json!({"goal":args.prompt,"requirements":args.accept,"id":id,
                "thesis":c.lead,"investigations":c.investigations,"pages":pages});
            let verdict: Result<DecisionRecord> = structured(args, provider.as_ref(), credits, "lead-verdict",
                r#"Judge this single lead. KEEP only for a specific underserved buyer with first-hand independent evidence of pain, evidence about the strongest existing alternative, a plausible reason to switch and a cheap demand test. Check semantic relevance, independence and geography. A funding article or vendor's asserted TAM is not buyer evidence. DROP if affirmative evidence shows an existing product or manual workaround already solves the alleged unmet need. OPEN if the evidence is missing. For OPEN, give a precise question to investigate. Quotes must be verbatim. Return ONE JSON object, no wrapper or prose: {"id":0,"status":"drop","reason":"short rationale or missing question","buyer_evidence":null,"alternative_evidence":{"source_id":"S-...","quote":"short exact substring"},"alternative":"specific product or workaround","demand_test":null}. Use keep/drop/open and null for missing fields."#,
                &input).await;
            let c = &mut cases[id];
            let verdict = verdict.and_then(|d| {
                if d.id != id {
                    return Err("Adjudicator returned the wrong lead ID.".into());
                }
                validate(&d, c, &sources)?;
                Ok(d)
            });
            match verdict {
                Ok(d) => {
                    c.gap = d.reason.clone();
                    c.decision = Some(d);
                }
                Err(error) => {
                    c.gap = error;
                    c.decision = None;
                }
            }
        }
        feedback.clear();
        let any_open = cases
            .iter()
            .any(|c| c.decision.as_ref().is_none_or(|d| d.status == Status::Open));
        if any_open && wave < MAX_ROUNDS && *credits >= 3 {
            continue;
        }
        if cases
            .iter()
            .all(|c| c.decision.as_ref().is_none_or(|d| d.status == Status::Open))
        {
            feedback = "No lead has enough evidence even for a supported rejection.".into();
            break;
        }
        let report = output(&cases, &sources);
        let review:Result<Review>=structured(args,provider.as_ref(),credits,"opportunity-review",
            r#"Review the actual investigation against the user's goal and requirements. Reject any recommendation based on funding, generic adoption, or vendor marketing instead of independent buyer evidence and an unmet need relative to a named alternative. A defensible empty shortlist is preferable to unsupported ideas. Unverified leads are not negative findings. Return {"accepted":true,"unmet":[]} or {"accepted":false,"unmet":["specific gap"]}."#,
            &json!({"goal":args.prompt,"requirements":args.accept,"report":report})).await;
        match review {
            Ok(r) if r.accepted && r.unmet.is_empty() => {
                accepted = true;
                break;
            }
            Ok(r) => {
                feedback = format!(
                    "Final review rejected the shortlist: {}",
                    r.unmet.join("; ")
                )
            }
            Err(e) => feedback = e,
        }
        // Reopen survivors for targeted investigation; do not resurrect killed leads.
        for c in &mut cases {
            if c.decision
                .as_ref()
                .is_some_and(|d| d.status != Status::Drop)
            {
                c.decision = None;
                c.gap = feedback.clone();
            }
        }
    }
    let report = output(&cases, &sources);
    save_evidence(
        path,
        &json!({"goal":args.prompt,"requirements":args.accept,"accepted":accepted,"waves":waves,
        "leads":cases,"sources":sources,"unmet":feedback,"remaining_requests":credits,"partial_report":report}),
    )?;
    if accepted {
        Ok(report)
    } else {
        Err(format!(
            "goal not achieved: opportunity investigation incomplete; evidence saved to {}",
            path.display()
        ))
    }
}
