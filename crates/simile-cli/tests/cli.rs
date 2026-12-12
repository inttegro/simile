use snapbox::cmd::Command;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;

fn fixture(name: &str) -> String {
    format!(
        "{}/../simile-core/tests/fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    )
}

fn registry_home() -> PathBuf {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);

    std::env::temp_dir().join(format!(
        "simile-cli-registry-{}-{}",
        std::process::id(),
        SEQUENCE.fetch_add(1, Ordering::Relaxed)
    ))
}

fn simfile_project() -> PathBuf {
    let root = registry_home().with_extension("project");
    drop(fs::remove_dir_all(&root));
    fs::create_dir_all(&root).unwrap_or_else(|error| panic!("{error}"));
    for (source, destination) in [
        ("service-orders.hcl", "Simfile"),
        ("run-orders.yaml", "run-orders.yaml"),
        ("orders.hcl", "orders.hcl"),
    ] {
        fs::copy(fixture(source), root.join(destination)).unwrap_or_else(|error| panic!("{error}"));
    }
    root
}

fn remote_service_configuration() -> (String, thread::JoinHandle<()>) {
    let openapi =
        fs::read_to_string(fixture("run-orders.yaml")).unwrap_or_else(|error| panic!("{error}"));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap_or_else(|error| panic!("{error}"));
    let address = listener
        .local_addr()
        .unwrap_or_else(|error| panic!("{error}"));
    let config = format!(
        "service \"orders\" {{\n  listen {{ port = 4343 }}\n  openapi {{ url = \"http://{address}/openapi.yaml\" }}\n}}\n"
    );
    let server = thread::spawn(move || {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().unwrap_or_else(|error| panic!("{error}"));
            let mut request = [0_u8; 2048];
            let read = stream
                .read(&mut request)
                .unwrap_or_else(|error| panic!("{error}"));
            let request = String::from_utf8_lossy(&request[..read]);
            let (content_type, body) = if request.contains("GET /config.hcl ") {
                ("text/plain", config.as_str())
            } else {
                ("application/yaml", openapi.as_str())
            };
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap_or_else(|error| panic!("{error}"));
        }
    });
    (format!("http://{address}/config.hcl"), server)
}

fn reference_service(
    status: u16,
    content_type: &'static str,
    body: &'static str,
) -> (String, thread::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap_or_else(|error| panic!("{error}"));
    let address = listener
        .local_addr()
        .unwrap_or_else(|error| panic!("{error}"));
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap_or_else(|error| panic!("{error}"));
        let mut request = Vec::new();
        let mut buffer = [0_u8; 4096];
        loop {
            let read = stream
                .read(&mut buffer)
                .unwrap_or_else(|error| panic!("{error}"));
            if read == 0 {
                break;
            }
            request.extend_from_slice(&buffer[..read]);
            if request.windows(4).any(|window| window == b"\r\n\r\n") {
                break;
            }
        }
        let header_end = request
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .map(|index| index + 4)
            .unwrap_or(request.len());
        let headers = String::from_utf8_lossy(&request[..header_end]);
        let content_length = headers
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().ok())
                    .flatten()
            })
            .unwrap_or_default();
        while request.len() < header_end + content_length {
            let read = stream
                .read(&mut buffer)
                .unwrap_or_else(|error| panic!("{error}"));
            if read == 0 {
                break;
            }
            request.extend_from_slice(&buffer[..read]);
        }
        write!(
            stream,
            "HTTP/1.1 {status} Test\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap_or_else(|error| panic!("{error}"));
        String::from_utf8_lossy(&request).into_owned()
    });
    (format!("http://{address}"), server)
}

#[test]
fn prints_version_as_json() {
    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .args(["--output", "json", "version"])
        .assert()
        .success()
        .stdout_eq(concat!(
            "{\n",
            "  \"version\": \"0.6.0\",\n",
            "  \"architecture\": \"[..]\",\n",
            "  \"operatingSystem\": \"[..]\"\n",
            "}\n"
        ));
}

#[test]
fn exposes_the_terminal_and_web_console_forms() {
    let help = Command::new(snapbox::cmd::cargo_bin!("simile"))
        .args(["console", "--help"])
        .output()
        .unwrap_or_else(|error| panic!("{error}"));
    assert!(help.status.success());
    let help = String::from_utf8_lossy(&help.stdout);
    let usage = format!(
        "Usage: simile{} console [OPTIONS] [SERVICE]",
        std::env::consts::EXE_SUFFIX
    );
    assert!(help.contains(&usage));
    assert!(help.contains("--web"));
    assert!(help.contains("Open the console in the system browser instead of the terminal"));

    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .args(["--output", "json", "console"])
        .assert()
        .failure()
        .stderr_eq("invalid command arguments: console is interactive and does not support --output json\n");
}

#[test]
fn exposes_the_embedded_browser_playground() {
    let help = Command::new(snapbox::cmd::cargo_bin!("simile"))
        .args(["playground", "--help"])
        .output()
        .unwrap_or_else(|error| panic!("{error}"));
    assert!(help.status.success());
    let help = String::from_utf8_lossy(&help.stdout);
    let usage = format!(
        "Usage: simile{} playground [OPTIONS]",
        std::env::consts::EXE_SUFFIX
    );
    assert!(help.contains(&usage));
    assert!(help.contains("--port <PORT>"));
    assert!(help.contains("--no-open"));

    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .args(["--output", "json", "playground"])
        .assert()
        .failure()
        .stderr_eq(
            "invalid command arguments: playground is interactive and does not support --output json\n",
        );
}

#[test]
fn doctor_writes_machine_output_only_to_stdout() {
    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .args(["--output", "json", "doctor"])
        .assert()
        .success()
        .stdout_eq(concat!(
            "{\n",
            "  \"ok\": true,\n",
            "  \"checks\": [\n",
            "    {\n",
            "      \"name\": \"build\",\n",
            "      \"status\": \"pass\",\n",
            "      \"detail\": \"simile 0.6.0\"\n",
            "    },\n",
            "    {\n",
            "      \"name\": \"current-directory\",\n",
            "      \"status\": \"pass\",\n",
            "      \"detail\": \"[..]\"\n",
            "    }\n",
            "  ]\n",
            "}\n"
        ))
        .stderr_eq("");
}

#[test]
fn compiles_a_service_contract_as_json() {
    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .args([
            "--output",
            "json",
            "compile",
            &fixture("orders.yaml"),
            "--behavior",
            &fixture("orders.hcl"),
        ])
        .assert()
        .success()
        .stdout_eq(concat!(
            "{\n",
            "  \"service\": \"Orders\",\n",
            "  \"serviceVersion\": \"1.0.0\",\n",
            "  \"contractFormat\": \"openapi\",\n",
            "  \"openapiVersion\": \"3.2.1\",\n",
            "  \"operations\": 1,\n",
            "  \"openapiDefaults\": 0,\n",
            "  \"hclBehaviors\": 1,\n",
            "  \"asyncOperations\": 1,\n",
            "  \"backends\": 1,\n",
            "  \"webhooks\": 0,\n",
            "  \"webhookEmissions\": 0,\n",
            "  \"faults\": 0,\n",
            "  \"faultProfiles\": 0,\n",
            "  \"heuristicPolicy\": \"standard\"\n",
            "}\n"
        ))
        .stderr_eq("");
}

#[test]
fn compiles_smithy_and_typescript_contracts_as_json() {
    for (source, format, schema_version) in [
        (
            "orders.smithy",
            "smithy",
            "JSON Schema 2020-12-compatible Smithy 2.0",
        ),
        (
            "orders.d.ts",
            "typescript",
            "JSON Schema 2020-12-compatible TypeScript declarations",
        ),
    ] {
        let output = Command::new(snapbox::cmd::cargo_bin!("simile"))
            .args(["--output", "json", "compile", &fixture(source)])
            .output()
            .unwrap_or_else(|error| panic!("{error}"));
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let report: serde_json::Value =
            serde_json::from_slice(&output.stdout).unwrap_or_else(|error| panic!("{error}"));

        assert_eq!(report["service"], "Orders");
        assert_eq!(report["contractFormat"], format);
        assert_eq!(report["openapiVersion"], schema_version);
        assert_eq!(report["operations"], 1);
    }
}

#[test]
fn start_rejects_a_name_that_does_not_match_the_service_configuration() {
    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .args([
            "start",
            "payments",
            "--config",
            &fixture("service-orders.hcl"),
        ])
        .assert()
        .failure()
        .stderr_eq(concat!(
            "🎭 simile v0.6.0\n",
            "▸ preparing payments\n",
            "✗ could not prepare payments [..]\n",
            "service configuration names `orders`, but `payments` was requested\n"
        ));
}

#[test]
fn start_rejects_port_zero_before_reading_the_configuration() {
    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .args([
            "start",
            "orders",
            "--config",
            "does-not-exist.hcl",
            "--port",
            "0",
        ])
        .assert()
        .failure()
        .stderr_eq(concat!(
            "error: invalid value '0' for '--port <PORT>': 0 is not in 1..=65535\n",
            "\n",
            "For more information, try '--help'.\n"
        ));
}

#[test]
fn supervises_a_test_command_against_the_current_simfile() {
    let project = simfile_project();
    let home = registry_home();
    let binary = snapbox::cmd::cargo_bin!("simile");

    Command::new(binary)
        .current_dir(&project)
        .env("SIMILE_HOME", &home)
        .args([
            std::ffi::OsStr::new("test"),
            std::ffi::OsStr::new("--"),
            binary.as_os_str(),
            std::ffi::OsStr::new("version"),
        ])
        .assert()
        .success()
        .stdout_eq(concat!("simile 0.6.0\n", "target [..]\n"))
        .stderr_eq(concat!(
            "🎭 simile v0.6.0\n",
            "▸ preparing the current Simfile\n",
            "✓ prepared orders [..]\n",
            "▸ starting orders\n",
            "✓ orders ready at http://127.0.0.1:[..]\n",
            "▸ running test command\n",
            "✓ test command passed [..]\n"
        ));

    fs::remove_dir_all(project).unwrap_or_else(|error| panic!("{error}"));
    fs::remove_dir_all(home).unwrap_or_else(|error| panic!("{error}"));
}

#[cfg(unix)]
#[test]
fn injects_the_selected_profile_and_bound_service_address() {
    let home = registry_home();
    drop(fs::remove_dir_all(&home));

    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .env("SIMILE_HOME", &home)
        .args([
            "register",
            "payments",
            "--config",
            &fixture("setup-service.hcl"),
        ])
        .assert()
        .success();
    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .env("SIMILE_HOME", &home)
        .args([
            "setup",
            "payments",
            "--profile",
            "ci",
            "--set",
            "name=CI integration",
        ])
        .assert()
        .success();

    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .env("SIMILE_HOME", &home)
        .args([
            "test",
            "payments",
            "--profile",
            "ci",
            "--",
            "sh",
            "-c",
            concat!(
                "test \"$SIMILE_SERVICE\" = payments && ",
                "test \"$SIMILE_PROFILE\" = ci && ",
                "test -n \"$API_KEY\" && ",
                "case \"$SIMILE_BASE_URL\" in http://127.0.0.1:*) exit 0;; *) exit 9;; esac"
            ),
        ])
        .assert()
        .success()
        .stdout_eq("")
        .stderr_eq(concat!(
            "🎭 simile v0.6.0\n",
            "▸ preparing payments\n",
            "✓ prepared payments [..]\n",
            "▸ starting payments\n",
            "✓ payments ready at http://127.0.0.1:[..]\n",
            "  profile ci\n",
            "▸ running test command\n",
            "✓ test command passed [..]\n"
        ));

    fs::remove_dir_all(home).unwrap_or_else(|error| panic!("{error}"));
}

#[cfg(unix)]
#[test]
fn returns_the_test_commands_exit_code() {
    let home = registry_home();
    let output = std::process::Command::new(snapbox::cmd::cargo_bin!("simile"))
        .env("SIMILE_HOME", &home)
        .args([
            "test",
            "--config",
            &fixture("service-orders.hcl"),
            "--",
            "sh",
            "-c",
            "exit 7",
        ])
        .output()
        .unwrap_or_else(|error| panic!("{error}"));

    assert_eq!(output.status.code(), Some(7));
    fs::remove_dir_all(home).unwrap_or_else(|error| panic!("{error}"));
}

#[test]
fn registers_a_service_in_simile_home() {
    let home = registry_home();
    drop(fs::remove_dir_all(&home));

    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .env("SIMILE_HOME", &home)
        .args([
            "--output",
            "json",
            "register",
            "orders",
            "--config",
            &fixture("service-orders.hcl"),
        ])
        .assert()
        .success()
        .stdout_eq(concat!(
            "{\n",
            "  \"service\": \"orders\",\n",
            "  \"revision\": \"[..]\",\n",
            "  \"serviceVersion\": \"1.0.0\",\n",
            "  \"openapiVersion\": \"3.1.2\",\n",
            "  \"listen\": \"127.0.0.1:4242\",\n",
            "  \"operations\": 3,\n",
            "  \"backends\": 1,\n",
            "  \"asyncOperations\": 1,\n",
            "  \"directory\": \"[..]\",\n",
            "  \"config\": \"[..]/config.hcl\",\n",
            "  \"artifact\": \"[..]/service.similec\"\n",
            "}\n"
        ))
        .stderr_eq("");

    assert!(home.join("layout-version").is_file());
    assert!(home.join("services/orders/current").is_file());

    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .env("SIMILE_HOME", &home)
        .args([
            "register",
            "orders",
            "--config",
            &fixture("service-orders.hcl"),
        ])
        .assert()
        .failure()
        .stderr_eq(concat!(
            "🎭 simile v0.6.0\n",
            "▸ registering orders\n",
            "✗ could not register orders [..]\n",
            "service `orders` is already registered; pass --force to replace it\n"
        ));

    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .env("SIMILE_HOME", &home)
        .args([
            "register",
            "orders",
            "--config",
            &fixture("service-orders.hcl"),
            "--force",
        ])
        .assert()
        .success();

    fs::remove_dir_all(home).unwrap_or_else(|error| panic!("{error}"));
}

#[test]
fn discovers_and_infers_the_service_from_the_current_simfile() {
    let project = simfile_project();
    let home = project.join(".simile");

    let registration = Command::new(snapbox::cmd::cargo_bin!("simile"))
        .current_dir(&project)
        .env("SIMILE_HOME", &home)
        .args(["--output", "json", "register"])
        .output()
        .unwrap_or_else(|error| panic!("{error}"));
    assert!(
        registration.status.success(),
        "{}",
        String::from_utf8_lossy(&registration.stderr)
    );
    let registration: serde_json::Value =
        serde_json::from_slice(&registration.stdout).unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(registration["service"], "orders");

    assert!(home.join("services/orders/current").is_file());

    let output = Command::new(snapbox::cmd::cargo_bin!("simile"))
        .current_dir(&project)
        .args(["--output", "json", "describe"])
        .output()
        .unwrap_or_else(|error| panic!("{error}"));
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(report["service"], "orders");
    let reported_source = PathBuf::from(
        report["source"]
            .as_str()
            .unwrap_or_else(|| panic!("describe source must be a string")),
    )
    .canonicalize()
    .unwrap_or_else(|error| panic!("{error}"));
    let expected_source = project
        .join("Simfile")
        .canonicalize()
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(reported_source, expected_source);

    fs::remove_dir_all(project).unwrap_or_else(|error| panic!("{error}"));
}

#[test]
fn reports_a_missing_simfile_with_the_expected_recovery() {
    let project = registry_home().with_extension("empty-project");
    drop(fs::remove_dir_all(&project));
    fs::create_dir_all(&project).unwrap_or_else(|error| panic!("{error}"));

    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .current_dir(&project)
        .args(["describe"])
        .assert()
        .failure()
        .stderr_eq("no Simfile found at `[..]Simfile`; create one or pass --config URL_OR_FILE\n");

    fs::remove_dir_all(project).unwrap_or_else(|error| panic!("{error}"));
}

#[test]
fn describes_a_transient_service_from_the_compiled_artifact() {
    let output = Command::new(snapbox::cmd::cargo_bin!("simile"))
        .args([
            "--output",
            "json",
            "--verbose",
            "describe",
            "service",
            "orders",
            "--config",
            &fixture("service-described.hcl"),
        ])
        .output()
        .unwrap_or_else(|error| panic!("{error}"));
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).unwrap_or_else(|error| panic!("{error}"));

    assert_eq!(report["service"], "orders");
    assert_eq!(
        report["description"],
        "An emulator for order integration tests."
    );
    assert_eq!(report["operations"][0]["key"], "GET /health");
    assert!(
        report["operations"]
            .as_array()
            .is_some_and(|operations| operations.iter().any(|operation| {
                operation["operationId"] == "createOrder"
                    && operation["description"] == "Create and accept an order."
            }))
    );
    assert_eq!(
        report["scenarios"][0]["description"],
        "Return a valid order response slowly."
    );
    assert_eq!(
        report["faults"][0]["description"],
        "Delay the completed response before delivery."
    );
    assert_eq!(
        report["backends"][0]["description"],
        "Carries accepted orders to background processors."
    );
    assert_eq!(report["principalSetups"][0]["principal"], "merchant");
    assert_eq!(report["principalSetups"][0]["operationId"], "createOrder");
    assert_eq!(
        report["principalSetups"][0]["collects"][0]["name"],
        "product"
    );
    assert_eq!(report["principalSetups"][0]["issues"][0]["sensitive"], true);
}

#[test]
fn describes_a_service_as_a_compact_human_overview() {
    let output = Command::new(snapbox::cmd::cargo_bin!("simile"))
        .args([
            "--color",
            "never",
            "describe",
            "service",
            "orders",
            "--config",
            &fixture("service-described.hcl"),
        ])
        .output()
        .unwrap_or_else(|error| panic!("{error}"));
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap_or_else(|error| panic!("{error}"));

    for expected in [
        "Runtime\n",
        "Contract\n",
        "Service model\n",
        "Operations           3\n",
        "Scenarios            1\n",
        "Protocol errors      7\n",
        "Use --verbose to list named objects and operation outcomes.\n",
    ] {
        assert!(
            stdout.contains(expected),
            "missing `{expected}` in:\n{stdout}"
        );
    }
    assert!(!stdout.contains("slow_order"));

    let verbose = Command::new(snapbox::cmd::cargo_bin!("simile"))
        .args([
            "--color",
            "never",
            "--verbose",
            "describe",
            "service",
            "orders",
            "--config",
            &fixture("service-described.hcl"),
        ])
        .output()
        .unwrap_or_else(|error| panic!("{error}"));
    assert!(
        verbose.status.success(),
        "{}",
        String::from_utf8_lossy(&verbose.stderr)
    );
    let stdout = String::from_utf8(verbose.stdout).unwrap_or_else(|error| panic!("{error}"));
    assert!(stdout.contains("Scenarios (1)\n  slow_order\n    0 outcomes · 1 fault\n"));
}

#[test]
fn setup_generates_a_readable_profile_name_for_one_principal() {
    let home = registry_home();
    drop(fs::remove_dir_all(&home));

    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .env("SIMILE_HOME", &home)
        .args([
            "register",
            "payments",
            "--config",
            &fixture("setup-service.hcl"),
        ])
        .assert()
        .success();

    let output = Command::new(snapbox::cmd::cargo_bin!("simile"))
        .env("SIMILE_HOME", &home)
        .args([
            "--output",
            "json",
            "setup",
            "payments",
            "--set",
            "name=Generated integration",
        ])
        .output()
        .unwrap_or_else(|error| panic!("{error}"));
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).unwrap_or_else(|error| panic!("{error}"));
    let name = report["profile"]["name"]
        .as_str()
        .unwrap_or_else(|| panic!("generated profile has a name"));
    let (adjective, second) = name
        .split_once('-')
        .unwrap_or_else(|| panic!("generated profile name has two words"));

    assert!(!adjective.is_empty());
    assert!(!second.is_empty());
    assert!(
        name.chars()
            .all(|character| character.is_ascii_lowercase() || character == '-')
    );
    assert_eq!(report["profile"]["principal"], "application");
    assert_eq!(report["profile"]["current"], true);
    assert!(home.join(format!("profiles/payments/{name}.env")).is_file());

    let second_output = Command::new(snapbox::cmd::cargo_bin!("simile"))
        .env("SIMILE_HOME", &home)
        .args([
            "--output",
            "json",
            "setup",
            "payments",
            "--set",
            "name=Another integration",
        ])
        .output()
        .unwrap_or_else(|error| panic!("{error}"));
    assert!(
        second_output.status.success(),
        "{}",
        String::from_utf8_lossy(&second_output.stderr)
    );
    let second_report: serde_json::Value =
        serde_json::from_slice(&second_output.stdout).unwrap_or_else(|error| panic!("{error}"));
    let second_name = second_report["profile"]["name"]
        .as_str()
        .unwrap_or_else(|| panic!("second generated profile has a name"));

    assert_ne!(name, second_name);
    assert!(
        home.join(format!("profiles/payments/{second_name}.env"))
            .is_file()
    );

    fs::remove_dir_all(home).unwrap_or_else(|error| panic!("{error}"));
}

#[test]
fn sets_up_and_selects_named_service_profiles_without_printing_secrets() {
    let home = registry_home();
    drop(fs::remove_dir_all(&home));

    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .env("SIMILE_HOME", &home)
        .args([
            "register",
            "payments",
            "--config",
            &fixture("setup-service.hcl"),
        ])
        .assert()
        .success();

    let setup = Command::new(snapbox::cmd::cargo_bin!("simile"))
        .env("SIMILE_HOME", &home)
        .args([
            "--output",
            "json",
            "setup",
            "payments",
            "--profile",
            "local",
            "--set",
            "name=Local integration",
            "--set",
            "webhook_url=https://example.test/hooks",
        ])
        .output()
        .unwrap_or_else(|error| panic!("{error}"));
    assert!(
        setup.status.success(),
        "{}",
        String::from_utf8_lossy(&setup.stderr)
    );
    let stdout = String::from_utf8(setup.stdout).unwrap_or_else(|error| panic!("{error}"));
    assert!(!stdout.contains("sk_simile_"));
    let report: serde_json::Value =
        serde_json::from_str(&stdout).unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(report["profile"]["name"], "local");
    assert_eq!(report["profile"]["principal"], "application");
    assert_eq!(report["profile"]["current"], true);
    assert_eq!(report["profile"]["webhookTargetConfigured"], true);
    assert_eq!(report["profile"]["credentialSchemes"][0], "apiKey");

    let credentials = home.join("profiles/payments/local.env");
    let contents = fs::read_to_string(&credentials).unwrap_or_else(|error| panic!("{error}"));
    assert!(contents.contains("API_KEY=\"sk_simile_"));

    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .env("SIMILE_HOME", &home)
        .args(["profiles", "payments"])
        .assert()
        .success()
        .stdout_eq(concat!(
            "Profiles payments · 1 configured\n",
            "active local · application · current\n"
        ));

    fs::remove_dir_all(home).unwrap_or_else(|error| panic!("{error}"));
}

#[test]
fn keeps_reporting_consent_profile_owned_and_contact_private() {
    let home = registry_home();
    drop(fs::remove_dir_all(&home));

    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .env("SIMILE_HOME", &home)
        .args([
            "register",
            "payments",
            "--config",
            &fixture("reporting-service.hcl"),
        ])
        .assert()
        .success();

    let description = Command::new(snapbox::cmd::cargo_bin!("simile"))
        .env("SIMILE_HOME", &home)
        .args(["--output", "json", "describe", "service", "payments"])
        .output()
        .unwrap_or_else(|error| panic!("{error}"));
    assert!(
        description.status.success(),
        "{}",
        String::from_utf8_lossy(&description.stderr)
    );
    let description: serde_json::Value =
        serde_json::from_slice(&description.stdout).unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        description["reportingEndpoint"],
        "http://127.0.0.1:8787/v1/reports"
    );

    let setup = Command::new(snapbox::cmd::cargo_bin!("simile"))
        .env("SIMILE_HOME", &home)
        .args([
            "--output",
            "json",
            "setup",
            "payments",
            "--profile",
            "ci",
            "--set",
            "name=CI integration",
            "--reporting",
            "automatic",
            "--report-contact",
            "developer@example.com",
        ])
        .output()
        .unwrap_or_else(|error| panic!("{error}"));
    assert!(
        setup.status.success(),
        "{}",
        String::from_utf8_lossy(&setup.stderr)
    );
    let setup: serde_json::Value =
        serde_json::from_slice(&setup.stdout).unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(setup["reporting"]["automatic"], true);
    assert_eq!(setup["reporting"]["contact"], "d***@example.com");
    assert!(!setup.to_string().contains("developer@example.com"));

    let inspected = Command::new(snapbox::cmd::cargo_bin!("simile"))
        .env("SIMILE_HOME", &home)
        .args(["--output", "json", "reporting", "payments"])
        .output()
        .unwrap_or_else(|error| panic!("{error}"));
    assert!(
        inspected.status.success(),
        "{}",
        String::from_utf8_lossy(&inspected.stderr)
    );
    let inspected: serde_json::Value =
        serde_json::from_slice(&inspected.stdout).unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(inspected[0]["profile"], "ci");
    assert_eq!(inspected[0]["contact"], "d***@example.com");
    assert_eq!(inspected[0]["endpoint"], "http://127.0.0.1:8787/v1/reports");
    assert!(!inspected.to_string().contains("developer@example.com"));

    let preference = home.join("reporting/payments/ci.json");
    let metadata = fs::metadata(&preference).unwrap_or_else(|error| panic!("{error}"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
    }
    #[cfg(not(unix))]
    drop(metadata);
    assert!(
        fs::read_to_string(&preference)
            .unwrap_or_else(|error| panic!("{error}"))
            .contains("developer@example.com")
    );

    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .env("SIMILE_HOME", &home)
        .args(["reporting", "payments", "--profile", "ci", "--mode", "off"])
        .assert()
        .success();
    assert!(!preference.exists());

    fs::remove_dir_all(home).unwrap_or_else(|error| panic!("{error}"));
}

#[test]
fn registers_a_service_from_a_remote_configuration() {
    let home = registry_home();
    drop(fs::remove_dir_all(&home));
    let (config_url, server) = remote_service_configuration();

    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .env("SIMILE_HOME", &home)
        .args([
            "--output",
            "json",
            "register",
            "orders",
            "--config",
            &config_url,
        ])
        .assert()
        .success()
        .stdout_eq(concat!(
            "{\n",
            "  \"service\": \"orders\",\n",
            "  \"revision\": \"[..]\",\n",
            "  \"serviceVersion\": \"1.0.0\",\n",
            "  \"openapiVersion\": \"3.1.2\",\n",
            "  \"listen\": \"127.0.0.1:4343\",\n",
            "  \"operations\": 3,\n",
            "  \"backends\": 0,\n",
            "  \"asyncOperations\": 0,\n",
            "  \"directory\": \"[..]\",\n",
            "  \"config\": \"[..]/config.hcl\",\n",
            "  \"artifact\": \"[..]/service.similec\"\n",
            "}\n"
        ));

    server
        .join()
        .unwrap_or_else(|error| std::panic::resume_unwind(error));
    fs::remove_dir_all(home).unwrap_or_else(|error| panic!("{error}"));
}

#[test]
fn removes_only_an_exactly_confirmed_registered_service() {
    let home = registry_home();
    drop(fs::remove_dir_all(&home));

    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .env("SIMILE_HOME", &home)
        .args(["remove", "orders"])
        .assert()
        .failure()
        .stderr_eq(concat!(
            "error: the following required arguments were not provided:\n",
            "  --confirm <SERVICE>\n",
            "\n",
            "Usage: simile[EXE] remove --confirm <SERVICE> <SERVICE>\n",
            "\n",
            "For more information, try '--help'.\n"
        ));

    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .env("SIMILE_HOME", &home)
        .args([
            "register",
            "orders",
            "--config",
            &fixture("service-orders.hcl"),
        ])
        .assert()
        .success();

    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .env("SIMILE_HOME", &home)
        .args(["remove", "orders", "--confirm", "payments"])
        .assert()
        .failure()
        .stderr_eq("service removal not confirmed; --confirm must exactly match `orders`\n");
    assert!(home.join("services/orders/current").is_file());

    let removed_directory = home.join("services").join("orders");
    let output = Command::new(snapbox::cmd::cargo_bin!("simile"))
        .env("SIMILE_HOME", &home)
        .args([
            "--output",
            "json",
            "remove",
            "orders",
            "--confirm",
            "orders",
        ])
        .output()
        .unwrap_or_else(|error| panic!("{error}"));
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(report["service"], "orders");
    assert_eq!(
        report["directory"],
        removed_directory.to_string_lossy().as_ref()
    );

    assert!(!removed_directory.exists());
    assert!(home.join("layout-version").is_file());
    fs::remove_dir_all(home).unwrap_or_else(|error| panic!("{error}"));
}

#[test]
fn updates_a_registered_service_from_a_remote_configuration() {
    let home = registry_home();
    drop(fs::remove_dir_all(&home));
    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .env("SIMILE_HOME", &home)
        .args([
            "register",
            "orders",
            "--config",
            &fixture("service-orders.hcl"),
        ])
        .assert()
        .success();

    let (config_url, server) = remote_service_configuration();

    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .env("SIMILE_HOME", &home)
        .args([
            "--output",
            "json",
            "update",
            "orders",
            "--config",
            &config_url,
        ])
        .assert()
        .success()
        .stdout_eq(concat!(
            "{\n",
            "  \"service\": \"orders\",\n",
            "  \"revision\": \"[..]\",\n",
            "  \"serviceVersion\": \"1.0.0\",\n",
            "  \"openapiVersion\": \"3.1.2\",\n",
            "  \"listen\": \"127.0.0.1:4343\",\n",
            "  \"operations\": 3,\n",
            "  \"backends\": 0,\n",
            "  \"asyncOperations\": 0,\n",
            "  \"directory\": \"[..]\",\n",
            "  \"config\": \"[..]/config.hcl\",\n",
            "  \"artifact\": \"[..]/service.similec\"\n",
            "}\n"
        ));

    server
        .join()
        .unwrap_or_else(|error| std::panic::resume_unwind(error));
    let revision = fs::read_to_string(home.join("services/orders/current"))
        .unwrap_or_else(|error| panic!("{error}"));
    let manifest = fs::read_to_string(
        home.join("services/orders/revisions")
            .join(revision.trim())
            .join("manifest.json"),
    )
    .unwrap_or_else(|error| panic!("{error}"));
    assert!(manifest.contains(&config_url));
    fs::remove_dir_all(home).unwrap_or_else(|error| panic!("{error}"));
}

#[test]
fn start_reports_an_unregistered_service_without_config() {
    let home = registry_home();
    drop(fs::remove_dir_all(&home));

    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .env("SIMILE_HOME", &home)
        .args(["start", "orders"])
        .assert()
        .failure()
        .stderr_eq(concat!(
            "🎭 simile v0.6.0\n",
            "▸ preparing orders\n",
            "✗ could not prepare orders [..]\n",
            "service `orders` is not registered; run `simile register orders --config URL_OR_FILE`\n"
        ));
}

#[test]
fn writes_and_inspects_a_compiled_artifact() {
    let artifact = std::env::temp_dir().join(format!(
        "simile-cli-artifact-{}.similec",
        std::process::id()
    ));
    drop(fs::remove_file(&artifact));
    let artifact_path = artifact.to_string_lossy().into_owned();
    let rendered_artifact_path = artifact_path.replace('\\', "/");

    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .args([
            "compile",
            &fixture("orders.yaml"),
            "--module",
            &fixture("orders.hcl"),
            "--artifact",
            &artifact_path,
        ])
        .assert()
        .success()
        .stdout_eq(format!(
            concat!(
                "✓ compiled Orders 1.0.0\n",
                "  contract OpenAPI · JSON Schema 3.2.1 · 1 operation\n",
                "  behavior 0 contract defaults · 1 HCL overlay\n",
                "  runtime 1 async operation · 1 backend\n",
                "  webhooks 0 contracts · 0 emissions\n",
                "  faults 0 definitions · 0 profiles\n",
                "  heuristics standard\n",
                // Why: the CLI snapshot must expose the artifact envelope version so consumers
                // can diagnose incompatible compiled action vocabularies.
                "  artifact {} · format 24 · [..] bytes\n",
                "  digest sha256:[..]\n"
            ),
            rendered_artifact_path
        ));

    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .args(["--output", "json", "inspect", &artifact_path])
        .assert()
        .success()
        .stdout_eq(concat!(
            "{\n",
            // Why: machine-readable inspection must report the same envelope version as the
            // human compile output so tooling cannot ignore state-projection runtime records.
            "  \"formatVersion\": 24,\n",
            "  \"compilerVersion\": \"0.6.0\",\n",
            "  \"service\": \"Orders\",\n",
            "  \"serviceVersion\": \"1.0.0\",\n",
            "  \"openapiVersion\": \"3.2.1\",\n",
            "  \"heuristicPolicy\": \"standard\",\n",
            "  \"operations\": 1,\n",
            "  \"parameters\": 0,\n",
            "  \"requestBodies\": 0,\n",
            "  \"responseBodies\": 0,\n",
            "  \"schemaNodes\": 0,\n",
            "  \"heuristicRules\": 0,\n",
            "  \"responses\": 1,\n",
            "  \"outcomes\": 1,\n",
            "  \"providerAuthoredOutcomes\": 0,\n",
            "  \"scenarioSelections\": 0,\n",
            "  \"scenarioFaults\": 0,\n",
            "  \"faults\": 0,\n",
            "  \"faultProfiles\": 0,\n",
            "  \"schemaSynthesizedOutcomes\": 0,\n",
            "  \"underspecifiedOperations\": 0,\n",
            "  \"publicExportSafe\": true,\n",
            "  \"operationOutcomes\": [\n",
            "    {\n",
            "      \"operation\": \"POST /orders\",\n",
            "      \"outcomes\": [\n",
            "        {\n",
            "          \"name\": \"http_201\",\n",
            "          \"status\": 201,\n",
            "          \"provenance\": \"open_api_derived\"\n",
            "        }\n",
            "      ],\n",
            "      \"underspecified\": false\n",
            "    }\n",
            "  ],\n",
            "  \"valueNodes\": [..],\n",
            "  \"resources\": 1,\n",
            "  \"asyncOperations\": 1,\n",
            "  \"effects\": 0,\n",
            "  \"webhooks\": 0,\n",
            "  \"webhookEmissions\": 0,\n",
            "  \"providerAuthoredEffects\": 0,\n",
            "  \"conventionInferredEffects\": 0,\n",
            "  \"effectActions\": 0,\n",
            "  \"stateProjections\": 0,\n",
            "  \"encodedBytes\": [..],\n",
            "  \"payloadSha256\": \"[..]\",\n",
            "  \"webhookPolicy\": {\n",
            "    \"ordering\": \"best_effort\",\n",
            "    \"outOfOrderProbabilityPpm\": 100000,\n",
            "    \"reorderWindowMilliseconds\": 5000,\n",
            "    \"concurrency\": 8\n",
            "  },\n",
            "  \"securitySchemes\": 0,\n",
            "  \"principals\": 0,\n",
            "  \"profiles\": 0,\n",
            "  \"principalSetups\": 0\n",
            "}\n"
        ));

    fs::remove_file(artifact).unwrap_or_else(|error| panic!("{error}"));
}

#[test]
fn colors_task_progress_and_results_when_requested() {
    let output = Command::new(snapbox::cmd::cargo_bin!("simile"))
        .args([
            "--color",
            "always",
            "compile",
            &fixture("orders.yaml"),
            "--module",
            &fixture("orders.hcl"),
        ])
        .output()
        .unwrap_or_else(|error| panic!("{error}"));

    assert!(output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap_or_else(|error| panic!("{error}"));
    let stdout = String::from_utf8(output.stdout).unwrap_or_else(|error| panic!("{error}"));
    assert!(stderr.contains("\u{1b}[1m\u{1b}[32msimile\u{1b}[0m"));
    assert!(stderr.contains("\u{1b}[36m▸\u{1b}[0m"));
    assert!(stdout.contains("\u{1b}[32m✓\u{1b}[0m"));
}

#[test]
fn quiet_suppresses_task_progress() {
    let output = Command::new(snapbox::cmd::cargo_bin!("simile"))
        .args(["--quiet", "compile", &fixture("orders.yaml")])
        .output()
        .unwrap_or_else(|error| panic!("{error}"));

    assert!(output.status.success());
    assert!(output.stderr.is_empty());
}

#[test]
fn captures_replays_audits_and_verifies_a_conformance_bundle() {
    let root = registry_home().join("reproduction");
    drop(fs::remove_dir_all(&root));
    let bundle = root.join("cases").join("create-order");
    let artifact = root.join("orders.similec");

    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .args([
            "run",
            &fixture("run-orders.yaml"),
            "--operation-id",
            "createOrder",
            "--seed",
            "42",
            "--bundle",
            &bundle.to_string_lossy(),
        ])
        .assert()
        .success();
    assert!(bundle.join("bundle.json").is_file());
    assert!(bundle.join("service.similec").is_file());
    assert!(bundle.join("request.json").is_file());

    let replay = Command::new(snapbox::cmd::cargo_bin!("simile"))
        .args(["--output", "json", "replay", &bundle.to_string_lossy()])
        .output()
        .unwrap_or_else(|error| panic!("{error}"));
    assert!(
        replay.status.success(),
        "{}",
        String::from_utf8_lossy(&replay.stderr)
    );
    let replay: serde_json::Value =
        serde_json::from_slice(&replay.stdout).unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(replay["operation"], "POST /orders");
    assert_eq!(replay["seed"], 42);
    assert_eq!(replay["matched"], true);

    let conformance = Command::new(snapbox::cmd::cargo_bin!("simile"))
        .args([
            "--output",
            "json",
            "conformance",
            &root.join("cases").to_string_lossy(),
        ])
        .output()
        .unwrap_or_else(|error| panic!("{error}"));
    assert!(
        conformance.status.success(),
        "{}",
        String::from_utf8_lossy(&conformance.stderr)
    );
    let conformance: serde_json::Value =
        serde_json::from_slice(&conformance.stdout).unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(conformance["total"], 1);
    assert_eq!(conformance["passed"], 1);
    assert_eq!(conformance["failed"], 0);

    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .args([
            "compile",
            &fixture("run-orders.yaml"),
            "--artifact",
            &artifact.to_string_lossy(),
        ])
        .assert()
        .success();
    let audit = Command::new(snapbox::cmd::cargo_bin!("simile"))
        .args(["--output", "json", "audit", &artifact.to_string_lossy()])
        .output()
        .unwrap_or_else(|error| panic!("{error}"));
    assert!(
        audit.status.success(),
        "{}",
        String::from_utf8_lossy(&audit.stderr)
    );
    let audit: serde_json::Value =
        serde_json::from_slice(&audit.stdout).unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(audit["service"], "Orders");
    assert_eq!(audit["operations"], 3);
    assert!(audit["findings"].is_array());

    fs::remove_dir_all(root).unwrap_or_else(|error| panic!("{error}"));
}

#[test]
fn verifies_a_registered_service_against_a_reference_http_service() {
    let project = simfile_project();
    let home = registry_home();
    let bundle = home.join("cases").join("create-order");
    let report_path = home.join("verification.json");

    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .current_dir(&project)
        .env("SIMILE_HOME", &home)
        .args(["register", "orders"])
        .assert()
        .success();
    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .args([
            "run",
            &fixture("run-orders.yaml"),
            "--operation-id",
            "createOrder",
            "--seed",
            "42",
            "--bundle",
            &bundle.to_string_lossy(),
        ])
        .assert()
        .success();

    let (reference, server) = reference_service(
        201,
        "application/json",
        r#"{"id":"ord_simile","product":"beat_pack","quantity":2}"#,
    );
    let output = Command::new(snapbox::cmd::cargo_bin!("simile"))
        .env("SIMILE_HOME", &home)
        .args([
            "--output",
            "json",
            "verify",
            "orders",
            "--against",
            &reference,
            "--suite",
            &bundle.to_string_lossy(),
            "--header",
            "x-verification=test",
            "--report",
            &report_path.to_string_lossy(),
        ])
        .output()
        .unwrap_or_else(|error| panic!("{error}"));
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(report["total"], 1);
    assert_eq!(report["equivalent"], 1);
    assert_eq!(report["cases"][0]["classification"], "equivalent");
    assert_eq!(report["cases"][0]["simile"]["contractValid"], true);
    assert_eq!(report["cases"][0]["provider"]["contractValid"], true);
    assert!(report_path.is_file());

    let request = server.join().unwrap_or_else(|_| panic!("server panicked"));
    assert!(request.starts_with("POST /orders HTTP/1.1"));
    assert!(request.contains("x-verification: test"));

    let original_report = fs::read(&report_path).unwrap_or_else(|error| panic!("{error}"));
    let (reference, server) = reference_service(
        201,
        "application/json",
        r#"{"id":"ord_simile","product":"beat_pack","quantity":2}"#,
    );
    let output = Command::new(snapbox::cmd::cargo_bin!("simile"))
        .env("SIMILE_HOME", &home)
        .args([
            "verify",
            "orders",
            "--against",
            &reference,
            "--suite",
            &bundle.to_string_lossy(),
            "--report",
            &report_path.to_string_lossy(),
        ])
        .output()
        .unwrap_or_else(|error| panic!("{error}"));
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("already exists"));
    server.join().unwrap_or_else(|_| panic!("server panicked"));
    assert_eq!(
        fs::read(&report_path).unwrap_or_else(|error| panic!("{error}")),
        original_report
    );

    let (reference, server) = reference_service(
        201,
        "application/json",
        r#"{"product":"beat_pack","quantity":2}"#,
    );
    let output = Command::new(snapbox::cmd::cargo_bin!("simile"))
        .env("SIMILE_HOME", &home)
        .args([
            "--output",
            "json",
            "verify",
            "orders",
            "--against",
            &reference,
            "--suite",
            &bundle.to_string_lossy(),
        ])
        .output()
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(output.status.code(), Some(1));
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(report["providerDrift"], 1);
    assert_eq!(report["cases"][0]["classification"], "provider_drift");
    assert_eq!(report["cases"][0]["provider"]["contractValid"], false);
    server.join().unwrap_or_else(|_| panic!("server panicked"));

    fs::remove_dir_all(project).unwrap_or_else(|error| panic!("{error}"));
    fs::remove_dir_all(home).unwrap_or_else(|error| panic!("{error}"));
}

#[test]
fn runs_an_operation_by_id_with_a_synthesized_request() {
    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .args([
            "--output",
            "json",
            "--verbose",
            "run",
            &fixture("run-orders.yaml"),
            "--operation-id",
            "createOrder",
        ])
        .assert()
        .success()
        .stdout_eq(concat!(
            "{\n",
            "  \"service\": \"Orders\",\n",
            "  \"serviceVersion\": \"1.0.0\",\n",
            "  \"operation\": \"POST /orders\",\n",
            "  \"seed\": [..],\n",
            "  \"operationId\": \"createOrder\",\n",
            "  \"request\": {\n",
            "    \"source\": \"synthesized\",\n",
            "    \"contentType\": \"application/json\",\n",
            "    \"body\": {\n",
            "      \"product\": \"[..]\",\n",
            "      \"quantity\": [..]\n",
            "    }\n",
            "  },\n",
            "  \"response\": {\n",
            "    \"status\": 201,\n",
            "    \"contentType\": \"application/json\",\n",
            "    \"body\": {\n",
            "      \"id\": \"ord_simile\",\n",
            "      \"product\": \"[..]\",\n",
            "      \"quantity\": [..]\n",
            "    }\n",
            "  }\n",
            "}\n"
        ))
        .stderr_eq("");
}

#[test]
fn runs_an_operation_with_a_complete_request_object() {
    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .args([
            "--output",
            "json",
            "--verbose",
            "run",
            &fixture("run-orders.yaml"),
            "--operation-id",
            "createOrder",
            "--request",
            r#"{"headers":{"Content-Type":"application/json"},"body":{"product":"custom_jingle","quantity":4}}"#,
        ])
        .assert()
        .success()
        .stdout_eq(concat!(
            "{\n",
            "  \"service\": \"Orders\",\n",
            "  \"serviceVersion\": \"1.0.0\",\n",
            "  \"operation\": \"POST /orders\",\n",
            "  \"seed\": [..],\n",
            "  \"operationId\": \"createOrder\",\n",
            "  \"request\": {\n",
            "    \"source\": \"provided\",\n",
            "    \"headers\": {\n",
            "      \"Content-Type\": \"application/json\"\n",
            "    },\n",
            "    \"contentType\": \"application/json\",\n",
            "    \"body\": {\n",
            "      \"product\": \"custom_jingle\",\n",
            "      \"quantity\": 4\n",
            "    }\n",
            "  },\n",
            "  \"response\": {\n",
            "    \"status\": 201,\n",
            "    \"contentType\": \"application/json\",\n",
            "    \"body\": {\n",
            "      \"id\": \"ord_simile\",\n",
            "      \"product\": \"custom_jingle\",\n",
            "      \"quantity\": 4\n",
            "    }\n",
            "  }\n",
            "}\n"
        ));
}

#[test]
fn reads_a_complete_request_object_from_a_bare_file_path() {
    let request =
        std::env::temp_dir().join(format!("simile-cli-request-{}.json", std::process::id()));
    fs::write(
        &request,
        r#"{"headers":{"Content-Type":"application/json"},"body":{"product":"licensed_beat","quantity":2}}"#,
    )
    .unwrap_or_else(|error| panic!("{error}"));
    let request_path = request.to_string_lossy().into_owned();

    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .args([
            "run",
            &fixture("run-orders.yaml"),
            "--operation-id",
            "createOrder",
            "--request",
            &request_path,
        ])
        .assert()
        .success()
        .stdout_eq(concat!(
            "{\n",
            "  \"id\": \"ord_simile\",\n",
            "  \"product\": \"licensed_beat\",\n",
            "  \"quantity\": 2\n",
            "}\n"
        ));

    fs::remove_file(request).unwrap_or_else(|error| panic!("{error}"));
}

#[test]
fn reads_a_complete_request_object_from_standard_input() {
    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .args([
            "run",
            &fixture("run-orders.yaml"),
            "--operation-id",
            "createOrder",
            "--request",
            "-",
        ])
        .stdin(
            r#"{"headers":{"Content-Type":"application/json"},"body":{"product":"custom_jingle","quantity":3}}"#,
        )
        .assert()
        .success()
        .stdout_eq(concat!(
            "{\n",
            "  \"id\": \"ord_simile\",\n",
            "  \"product\": \"custom_jingle\",\n",
            "  \"quantity\": 3\n",
            "}\n"
        ));
}

#[test]
fn prints_only_the_pretty_response_payload_by_default() {
    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .args([
            "run",
            &fixture("run-orders.yaml"),
            "--operation-id",
            "createOrder",
        ])
        .assert()
        .success()
        .stdout_eq(concat!(
            "{\n",
            "  \"id\": \"ord_simile\",\n",
            "  \"product\": \"[..]\",\n",
            "  \"quantity\": [..]\n",
            "}\n"
        ))
        .stderr_eq("");
}

#[test]
fn colors_the_default_response_payload_when_requested() {
    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .args([
            "--color",
            "always",
            "run",
            &fixture("run-orders.yaml"),
            "--operation-id",
            "createOrder",
        ])
        .assert()
        .success()
        .stdout_eq(concat!(
            "{\n",
            "  \u{1b}[34m\"id\"\u{1b}[0m: \u{1b}[32m\"ord_simile\"\u{1b}[0m,\n",
            "  \u{1b}[34m\"product\"\u{1b}[0m: \u{1b}[32m\"[..]\"\u{1b}[0m,\n",
            "  \u{1b}[34m\"quantity\"\u{1b}[0m: \u{1b}[36m[..]\u{1b}[0m\n",
            "}\n"
        ))
        .stderr_eq("");
}

#[test]
fn keeps_explicit_json_output_free_of_color() {
    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .args([
            "--output",
            "json",
            "--color",
            "always",
            "run",
            &fixture("run-orders.yaml"),
            "--operation-id",
            "createOrder",
        ])
        .assert()
        .success()
        .stdout_eq(concat!(
            "{\n",
            "  \"id\": \"ord_simile\",\n",
            "  \"product\": \"[..]\",\n",
            "  \"quantity\": [..]\n",
            "}\n"
        ))
        .stderr_eq("");
}

#[test]
fn runs_a_bodyless_operation_by_structural_key() {
    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .args([
            "run",
            &fixture("run-orders.yaml"),
            "--operation",
            "GET /health",
        ])
        .assert()
        .success()
        .stdout_eq("null\n");
}

#[test]
fn synthesizes_an_optional_form_request() {
    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .args([
            "run",
            &fixture("run-orders.yaml"),
            "--operation-id",
            "optionalForm",
            "--content-type",
            "application/x-www-form-urlencoded",
            "--verbose",
        ])
        .assert()
        .success()
        .stdout_eq(concat!(
            "Ran POST /optional (optionalForm)\n",
            "seed [..]\n",
            "request synthesized · application/x-www-form-urlencoded\n",
            "{\"note\":\"[..]\"}\n",
            "response 204\n"
        ));
}

#[test]
fn reads_a_spec_url_without_a_path() {
    let source =
        fs::read_to_string(fixture("run-orders.yaml")).unwrap_or_else(|error| panic!("{error}"));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap_or_else(|error| panic!("{error}"));
    let address = listener
        .local_addr()
        .unwrap_or_else(|error| panic!("{error}"));
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap_or_else(|error| panic!("{error}"));
        let mut request = [0_u8; 2048];
        let _ = stream
            .read(&mut request)
            .unwrap_or_else(|error| panic!("{error}"));
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: application/yaml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            source.len(),
            source
        )
        .unwrap_or_else(|error| panic!("{error}"));
    });

    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .args([
            "run",
            "--spec-url",
            &format!("http://{address}/openapi.yaml"),
            "--operation",
            "GET /health",
        ])
        .assert()
        .success()
        .stdout_eq("null\n");
    server
        .join()
        .unwrap_or_else(|error| std::panic::resume_unwind(error));
}

#[test]
fn rejects_multiple_spec_sources_and_operation_selectors() {
    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .args([
            "run",
            &fixture("run-orders.yaml"),
            "--spec-url",
            "https://example.com/openapi.yaml",
            "--operation",
            "GET /health",
        ])
        .assert()
        .failure();

    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .args([
            "run",
            &fixture("run-orders.yaml"),
            "--operation",
            "POST /orders",
            "--operation-id",
            "createOrder",
        ])
        .assert()
        .failure();

    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .args([
            "run",
            &fixture("run-orders.yaml"),
            "--operation-id",
            "createOrder",
            "--body",
            "request.json",
        ])
        .assert()
        .failure();

    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .args([
            "run",
            &fixture("run-orders.yaml"),
            "--operation-id",
            "createOrder",
            "--request",
            "request.json",
            "--content-type",
            "application/json",
        ])
        .assert()
        .failure();
}

#[test]
fn validates_proxy_origins_before_starting_a_listener() {
    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .args(["proxy", "acme", "--to", "not-a-url"])
        .assert()
        .failure()
        .stderr_eq("invalid upstream URL `not-a-url`: expected an absolute HTTP or HTTPS URL\n");

    Command::new(snapbox::cmd::cargo_bin!("simile"))
        .args([
            "proxy",
            "acme",
            "--to",
            "https://api.acme.test",
            "--webhook-destination",
            "http://127.0.0.1:4000/hooks/acme",
        ])
        .assert()
        .failure();
}
