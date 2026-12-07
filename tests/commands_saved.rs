mod common;

use common::{
    Home,
    cli::{json, swarm_command, tool},
};
use std::path::Path;

fn commands(home: &Path, project: &Path, provider: &str) -> serde_json::Value {
    let output = swarm_command(home, &["commands", "--provider", provider, "--json"])
        .current_dir(project)
        .output()
        .unwrap();
    json(output)
}

#[test]
fn a_saved_list_is_used_until_a_skill_file_changes() {
    let claude = r#"{"type":"control_response","response":{"request_id":"swarm-commands","subtype":"success","response":{"commands":[{"name":"plan","description":"Plan"}]}}}"#;
    let pi = r#"{"type":"response","command":"get_commands","success":true,"data":{"commands":[{"name":"plan","source":"prompt"}]}}"#;
    for (provider, reply, skills) in [
        ("claude", claude, ".claude/skills"),
        ("pi", pi, ".agents/skills"),
    ] {
        let home = Home::new("commands-saved");
        let project = home.join("project");
        std::fs::create_dir_all(project.join(".git")).unwrap();
        let starts = home.join("starts");
        tool(
            &home,
            provider,
            &format!(
                "echo started >> '{}'\nread -r _\necho '{reply}'\nwhile read -r _; do :; done",
                starts.display()
            ),
        );
        let count = || std::fs::read_to_string(&starts).unwrap().lines().count();

        let first = commands(&home, &project, provider);
        assert!(
            first["commands"].to_string().contains("/plan"),
            "{provider}"
        );
        assert_eq!(commands(&home, &project, provider), first, "{provider}");
        assert_eq!(count(), 1, "{provider}");

        let skill = project.join(skills).join("new");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(
            skill.join("SKILL.md"),
            "---\nname: new\ndescription: New\n---\n",
        )
        .unwrap();
        commands(&home, &project, provider);
        assert_eq!(count(), 2, "{provider}");
    }
}

#[test]
fn a_saved_pi_model_list_is_used_until_pi_s_models_file_changes() {
    let home = Home::new("models-saved");
    std::fs::create_dir_all(home.join(".pi/agent")).unwrap();
    let starts = home.join("starts");
    tool(
        &home,
        "pi",
        &format!(
            "echo started >> '{}'\nprintf 'provider  model  context  max-out  thinking  images\\nacme  acme-1  200K  8K  yes  no\\n'",
            starts.display()
        ),
    );
    let models = || {
        json(
            swarm_command(&home, &["models", "--provider", "pi", "--json"])
                .current_dir(&home)
                .output()
                .unwrap(),
        )
    };
    let count = || std::fs::read_to_string(&starts).unwrap().lines().count();

    let first = models();
    assert!(first["models"].to_string().contains("acme-1"));
    assert_eq!(models(), first);
    assert_eq!(count(), 1);
    std::fs::write(home.join(".pi/agent/models.json"), "{}").unwrap();
    models();
    assert_eq!(count(), 2);
}
