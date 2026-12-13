use super::*;

fn mem(pairs: &[(&str, Option<&str>)]) -> Configuration {
    let mut c = Configuration::new();
    c.add(Provider::memory("m", pairs.iter().copied()));
    c
}

fn load(pairs: &[(&str, Option<&str>)]) -> Result<AgentOptions, ConfigError> {
    AgentOptions::load(&mem(pairs))
}

#[test]
fn conversions_match_dotnet() {
    // Expected values: .NET 10 ConfigurationBinder (sa-core check, "CFG" lines).
    let o = load(&[
        ("Agent:HeartbeatSeconds", Some("0xFFFFFFFF")),
        ("Agent:OutboxCapBytes", Some("&h10")),
        ("Agent:UploadBatchesPerCycle", Some(" 0x10 ")),
        ("Agent:UploadBlobsPerCycle", Some(" +7 ")),
        ("Agent:AutoUpdate", Some(" TRUE ")),
        ("Agent:BlobQueueCapBytes", Some("0XFF")),
    ])
    .unwrap();
    assert_eq!(o.heartbeat_seconds, -1);
    assert_eq!(o.outbox_cap_bytes, 16);
    assert_eq!(o.upload_batches_per_cycle, 16);
    assert_eq!(o.upload_blobs_per_cycle, 7);
    assert!(o.auto_update);
    assert!(
        !o.legacy_auto_migrate,
        "auto migrate is off unless the hub turns it on"
    );
    assert!(
        load(&[("Agent:LegacyAutoMigrate", Some("true"))])
            .unwrap()
            .legacy_auto_migrate
    );
    assert_eq!(o.blob_queue_cap_bytes, 255);
    assert!(
        !load(&[("Agent:AutoUpdate", Some("false\0\0"))])
            .unwrap()
            .auto_update
    );

    for (key, value, ty) in [
        ("Agent:HeartbeatSeconds", "abc", "System.Int32"),
        ("Agent:HeartbeatSeconds", "", "System.Int32"),
        ("Agent:HeartbeatSeconds", "99999999999", "System.Int32"),
        ("Agent:HeartbeatSeconds", "1,000", "System.Int32"),
        ("Agent:HeartbeatSeconds", "0x-1", "System.Int32"),
        ("Agent:HeartbeatSeconds", "\u{661}\u{662}", "System.Int32"),
        ("Agent:UploadBlobsPerCycle", "0x", "System.Int32"),
        ("Agent:OutboxCapBytes", "1.0e3", "System.Int64"),
        ("Agent:AutoUpdate", "", "System.Boolean"),
        ("Agent:AutoUpdate", "1", "System.Boolean"),
    ] {
        assert_eq!(
            load(&[(key, Some(value))]).unwrap_err(),
            ConfigError::Convert {
                value: value.into(),
                path: key.into(),
                type_name: ty
            },
            "{key}={value:?}"
        );
    }
    assert_eq!(
        load(&[("Agent:HeartbeatSeconds", Some("abc"))])
            .unwrap_err()
            .to_string(),
        "Failed to convert configuration value 'abc' at 'Agent:HeartbeatSeconds' to type 'System.Int32'."
    );
}

#[test]
fn session_is_off_unless_configured() {
    // RT-1318 S5 brief: session.enabled defaults to false; the tunables bind.
    let o = load(&[]).unwrap();
    assert_eq!(o.session, SessionOptions::default());
    assert!(!o.session.enabled);
    assert_eq!(o.session.ack_timeout_seconds, 5);
    assert_eq!(o.session.initial_credit_bytes, 1_048_552);
    assert_eq!(o.session.max_frame_bytes, 1_048_576);
    assert!(
        !o.session.commands,
        "RT-1318 S7: commands on the session default off"
    );
    let o = load(&[
        ("agent:session:enabled", Some("true")),
        ("Agent:Session:AckTimeoutSeconds", Some("9")),
        ("Agent:Session:InitialCreditBytes", Some("4096")),
        ("Agent:Session:MaxFrameBytes", Some("65536")),
        ("agent:session:commands", Some("true")),
    ])
    .unwrap();
    assert!(o.session.enabled);
    assert!(o.session.commands);
    assert_eq!(o.session.ack_timeout_seconds, 9);
    assert_eq!(o.session.initial_credit_bytes, 4096);
    assert_eq!(o.session.max_frame_bytes, 65536);
}

#[test]
fn nulls_and_collections_match_dotnet() {
    let o = load(&[
        ("Agent:HeartbeatSeconds", None),
        ("Agent:AutoUpdate", None),
        ("Agent:PrintRelay:Enabled", None),
        ("Agent:DataDir", None),
        ("Agent:CloudUrl", Some("")),
    ])
    .unwrap();
    assert_eq!(o.heartbeat_seconds, 0);
    assert!(!o.auto_update);
    assert!(!o.print_relay.enabled);
    assert_eq!(o.data_dir, None);
    assert_eq!(o.cloud_url.as_deref(), Some(""));

    let mut c = Configuration::new();
    c.add(
        Provider::json_text(
            "j",
            r#"{"Agent":{"HeartbeatSeconds":{"a":1},"PrintRelay":{"Ports":[1,"x",null,{},3],"PrinterSubnets":["a",null,{"b":1},["c"],"d"],"QueueDir":[]}}}"#,
        )
        .unwrap(),
    );
    let o = AgentOptions::load(&c).unwrap();
    assert_eq!(o.heartbeat_seconds, 15);
    assert_eq!(o.print_relay.ports, [9100, 1, 0, 0, 3]);
    assert_eq!(
        o.print_relay.printer_subnets,
        [Some("a".to_owned()), None, Some("d".to_owned())]
    );
    assert_eq!(o.print_relay.queue_dir.as_deref(), Some(""));
}

#[test]
fn host_layering_matches_dotnet() {
    let dir = std::env::temp_dir().join(format!("pda-cfg-{}", dl_uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("appsettings.json"),
        "{ // comment\n \"Agent\": { \"HeartbeatSeconds\": 20, /* x */ \"AutoUpdate\": \"False\",\n \"PrintRelay\": { \"Ports\": [9101, \"x\", 9102], \"PrinterSubnets\": [\"10.0.0.0/8\"], \"Enabled\": false, },\n \"CloudUrl\": null, \"SiteTimeZone\": \"\", \"BlobQueueCapBytes\": 1000 }, }",
    )
    .unwrap();
    let site = dir.join("site.json");
    std::fs::write(
        &site,
        "{\"agent\": {\"heartbeatseconds\": \"25\", \"DataDir\": \"C:\\\\Site\", \"PrintRelay\": {\"Ports\": [1, 2]}}}",
    )
    .unwrap();
    std::fs::write(
        dir.join("PdaSyncAgent.settings.Staging.json"),
        "{\"Agent\":{\"ParentPendingEscalateMinutes\":9}}",
    )
    .unwrap();
    let env = |prefix: &str| {
        Provider::environment_from(
            prefix,
            [
                ("Agent__UploadBatchesPerCycle", " 0x10 "),
                ("agent__uploadblobspercycle", " +7 "),
                ("DOTNET_ENVIRONMENT", "Staging"),
                ("DOTNET_Agent__UploadBacklogAlertBatches", "77"),
            ],
        )
    };
    let args = [
        "enroll",
        "--Agent:DataDir",
        "D:\\x",
        "/Agent:WebSocketFailuresBeforePoll=7",
        "--Agent:CommandWorkers=3",
        "--agent:HEARTBEATSECONDS=30",
        "--Agent:AutoUpdateCheckMinutes",
    ];
    let c = host_configuration_with(&args, &dir, &site, &env).unwrap();
    let o = AgentOptions::load(&c).unwrap();
    // .NET 10 ("CFG layered"): {"CloudUrl":null,"DataDir":"D:\\x","HeartbeatSeconds":30,
    // "SiteTimeZone":"","UploadBatchesPerCycle":16,"BlobQueueCapBytes":1000,
    // "UploadBlobsPerCycle":7,"WebSocketFailuresBeforePoll":7,"AutoUpdate":false,
    // "PrintRelay":{"Enabled":false,"PrinterSubnets":["10.0.0.0/8"],"Ports":[9100,1,2,9102]}}
    assert_eq!(o.cloud_url, None);
    assert_eq!(o.data_dir.as_deref(), Some("D:\\x"));
    assert_eq!(o.heartbeat_seconds, 30);
    assert_eq!(o.site_time_zone.as_deref(), Some(""));
    assert_eq!(o.upload_batches_per_cycle, 16);
    assert_eq!(o.blob_queue_cap_bytes, 1000);
    assert_eq!(o.upload_blobs_per_cycle, 7);
    assert_eq!(o.web_socket_failures_before_poll, 7);
    assert_eq!(o.command_workers, 3);
    assert_eq!(o.upload_parallel_streams, 4);
    assert!(!o.auto_update);
    assert_eq!(o.auto_update_check_minutes, 45);
    assert!(!o.print_relay.enabled);
    assert_eq!(
        o.print_relay.printer_subnets,
        [Some("10.0.0.0/8".to_owned())]
    );
    assert_eq!(o.print_relay.ports, [9100, 1, 2, 9102]);
    assert_eq!(o.parent_pending_escalate_minutes, 9);
    assert_eq!(o.upload_backlog_alert_batches, 77);
    std::fs::write(&site, "{\"Agent\":{\"A\":1,\"a\":2}}").unwrap();
    let err = host_configuration_with(&args, &dir, &site, &env).unwrap_err();
    assert!(
        err.to_string()
            .contains("A duplicate key 'Agent:a' was found."),
        "{err}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn defaults_match_dotnet() {
    let o = AgentOptions::default();
    assert_eq!(o.heartbeat_seconds, 15);
    assert_eq!(o.outbox_cap_bytes, 2_147_483_648);
    assert_eq!(o.blob_queue_cap_bytes, 536_870_912);
    assert_eq!(o.print_relay.ports, [9100]);
    if cfg!(windows) {
        assert!(site_settings_file().ends_with(r"MM\SyncAgent\appsettings.site.json"));
    } else {
        assert_eq!(default_data_dir(), PathBuf::from("/usr/share/MM/SyncAgent"));
    }
}
