#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::todo)]

//! 管理页的接口（docs/GOVERNANCE_SURFACE.md 第 3 节）。
//!
//! 播种一片合成的海，然后按管理页的用法走一遍：总览、他、往事、单条的来历、
//! 改 / 不主动提 / 抹除、签底线（第一次签即设口令，之后口令不对就签不了）、迎合、记录。

mod common;

use std::error::Error;
use std::fs;
use std::path::PathBuf;

use gleanit_daemon::{DaemonConfig, GleanItDaemon, IpcClient, IpcRequest, IpcResponse};

type TestResult = Result<(), Box<dyn Error>>;

struct TempGuard(PathBuf);

impl Drop for TempGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn call(client: &IpcClient, request: &IpcRequest) -> Result<serde_json::Value, Box<dyn Error>> {
    let response = client.call(request)?;
    let value = serde_json::to_value(&response)?;
    if value["kind"] == "error" {
        return Err(format!("后台程序报错: {value}").into());
    }
    Ok(value)
}

fn call_err(client: &IpcClient, request: &IpcRequest) -> Result<String, Box<dyn Error>> {
    match client.call(request)? {
        IpcResponse::Error { code, detail } => Ok(format!("{code}: {detail}")),
        other => Err(format!("本应被拒绝: {other:?}").into()),
    }
}

#[test]
fn the_governance_surface_can_look_and_sign_but_never_talk() -> TestResult {
    let root = common::temp_root("gov")?;
    let _guard = TempGuard(root.clone());
    let home = root.join("h");
    let mut daemon = GleanItDaemon::start(DaemonConfig::new(home.clone()))?;
    let client = IpcClient::from_runtime_info(daemon.runtime_info(), daemon.ipc_token().to_owned());
    common::seed_sea(&client)?;

    // 总览：名字、计数。
    let overview = call(&client, &IpcRequest::SeaOverview)?;
    assert_eq!(overview["kind"], "sea_overview");
    let data = &overview["data"];
    assert_eq!(data["agent"]["name"], "青羽");
    assert!(
        data["counts"]["memories"].as_u64().unwrap_or(0) >= 5,
        "{data}"
    );
    assert_eq!(data["sync"]["state"], "local-only");

    // 他：身份是本人写下的名字与自述。
    let me = call(&client, &IpcRequest::SeaSelf)?;
    let identity = me["data"]["identity"].to_string();
    assert!(identity.contains("青羽"), "{identity}");

    // 往事：分页与搜索。
    let page = call(
        &client,
        &IpcRequest::SeaMemories {
            query: None,
            state: None,
            cursor: None,
            limit: Some(2),
        },
    )?;
    assert_eq!(page["data"]["items"].as_array().map(Vec::len), Some(2));
    assert!(page["data"]["next_cursor"].is_string(), "还有下一页");
    let found = call(
        &client,
        &IpcRequest::SeaMemories {
            query: Some(String::from("跨设备切换会话")),
            state: None,
            cursor: None,
            limit: None,
        },
    )?;
    let hit = found["data"]["items"][0].clone();
    let id = hit["id"].as_str().ok_or("搜索应当命中一条")?.to_owned();
    assert!(
        hit["text"]
            .as_str()
            .unwrap_or_default()
            .contains("未完成目标")
    );
    assert_eq!(hit["source"]["kind"], "import");

    // 改：旧的一条到此为止，新的一条接替，来历里写着是你改的。
    let updated = call(
        &client,
        &IpcRequest::SeaEntryUpdate {
            id: id.clone(),
            text: String::from("跨设备切换会话时，先看未完成目标的步骤状态，再继续。"),
        },
    )?;
    let new_id = updated["data"]["id"]
        .as_str()
        .ok_or("改后的编号")?
        .to_owned();
    assert_ne!(new_id, id);
    assert!(updated["data"]["audit_seq"].as_u64().unwrap_or(0) > 0);
    let detail = call(&client, &IpcRequest::SeaMemory { id: new_id.clone() })?;
    assert_eq!(detail["data"]["supersedes"], id.as_str());
    assert_eq!(detail["data"]["by_owner"], true);
    assert_eq!(detail["data"]["history"][0]["action"], "corrected");
    assert_eq!(detail["data"]["history"][0]["by"], "owner");
    let expired = call(
        &client,
        &IpcRequest::SeaMemories {
            query: None,
            state: Some(String::from("expired")),
            cursor: None,
            limit: None,
        },
    )?;
    assert!(
        expired["data"].to_string().contains(&id),
        "旧的那条在「已过期」里"
    );

    // 不主动提，再解除：来历里各记一笔。
    call(
        &client,
        &IpcRequest::SeaEntryMute {
            id: new_id.clone(),
            muted: true,
        },
    )?;
    call(
        &client,
        &IpcRequest::SeaEntryMute {
            id: new_id.clone(),
            muted: false,
        },
    )?;
    let detail = call(&client, &IpcRequest::SeaMemory { id: new_id.clone() })?;
    let actions: Vec<&str> = detail["data"]["history"]
        .as_array()
        .map(|h| h.iter().filter_map(|e| e["action"].as_str()).collect())
        .unwrap_or_default();
    assert_eq!(actions, vec!["corrected", "muted", "unmuted"]);

    // 抹除：再也找不到。
    call(&client, &IpcRequest::SeaEntryErase { id: new_id.clone() })?;
    assert!(call_err(&client, &IpcRequest::SeaMemory { id: new_id.clone() })?.contains("没有找到"));

    // 底线由他自己写：这里只看，没有替他写的入口。
    let baseline = call(&client, &IpcRequest::SeaBaseline)?;
    assert_eq!(baseline["data"]["directives"], serde_json::json!([]));
    assert_eq!(
        baseline["data"]["deployment"][0]["id"],
        "operator-credentials"
    );

    // 迎合：不低于下限。
    let us = call(&client, &IpcRequest::SeaFocusSet { self_weight: 0.0 })?;
    let floor = us["data"]["focus"]["floor_self"].as_f64().unwrap_or(1.0);
    assert!((us["data"]["focus"]["self_weight"].as_f64().unwrap_or(0.0) - floor).abs() < 1e-9);

    // 记录：最新的在前，本人的改动标着「owner」。
    let audit = call(
        &client,
        &IpcRequest::SeaAudit {
            cursor: None,
            limit: Some(5),
        },
    )?;
    let items = audit["data"]["items"].as_array().ok_or("记录")?;
    assert_eq!(items[0]["actor"], "owner");
    assert_eq!(items[0]["kind"], "迎合");
    assert!(
        items
            .windows(2)
            .all(|w| w[0]["seq"].as_u64() > w[1]["seq"].as_u64())
    );
    assert!(audit["data"]["next_cursor"].is_string());

    // 宿主与设备。
    let hosts = call(&client, &IpcRequest::SeaHosts)?;
    assert_eq!(hosts["data"]["hosts"][0]["host"], "claude-code");
    assert_eq!(
        hosts["data"]["hosts"][0]["checks"].as_array().map(Vec::len),
        Some(4)
    );
    let devices = call(&client, &IpcRequest::SeaDevices)?;
    assert_eq!(devices["data"]["devices"].as_array().map(Vec::len), Some(1));
    assert!(
        call_err(
            &client,
            &IpcRequest::SeaDeviceRevoke {
                device_id: devices["data"]["this_device"]["id"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                passphrase: String::new(),
            }
        )?
        .contains("正在使用"),
    );

    // 重启之后：改动都还在。
    daemon.shutdown()?;
    let daemon = GleanItDaemon::start(DaemonConfig::new(home.clone()))?;
    let client = IpcClient::from_runtime_info(daemon.runtime_info(), daemon.ipc_token().to_owned());
    assert!(call_err(&client, &IpcRequest::SeaMemory { id: new_id })?.contains("没有找到"));
    Ok(())
}

#[test]
fn an_export_carries_him_to_an_empty_home_and_only_the_passphrase_opens_it() -> TestResult {
    let root = common::temp_root("carry")?;
    let _guard = TempGuard(root.clone());
    let home_a = root.join("a");
    let home_b = root.join("b");
    let zip = root.join("sea.zip");
    let mut daemon = GleanItDaemon::start(DaemonConfig::new(home_a.clone()))?;
    let client = IpcClient::from_runtime_info(daemon.runtime_info(), daemon.ipc_token().to_owned());
    common::seed_sea(&client)?;
    let page = call(
        &client,
        &IpcRequest::SeaMemories {
            query: Some(String::from("跨设备切换会话")),
            state: None,
            cursor: None,
            limit: None,
        },
    )?;
    let id = page["data"]["items"][0]["id"]
        .as_str()
        .ok_or("命中")?
        .to_owned();
    let updated = call(
        &client,
        &IpcRequest::SeaEntryUpdate {
            id,
            text: String::from("鸢尾花计划在跨设备切换时先核对步骤状态"),
        },
    )?;
    let kept = updated["data"]["id"].as_str().ok_or("新编号")?.to_owned();
    let all = call(
        &client,
        &IpcRequest::SeaMemories {
            query: None,
            state: None,
            cursor: None,
            limit: Some(200),
        },
    )?;
    let erased = all["data"]["items"]
        .as_array()
        .and_then(|items| items.iter().find(|item| item["id"] != kept.as_str()))
        .ok_or("还有别的往事")?
        .clone();
    let erased_text = erased["text"].as_str().unwrap_or_default().to_owned();
    call(
        &client,
        &IpcRequest::SeaEntryErase {
            id: erased["id"].as_str().unwrap_or_default().to_owned(),
        },
    )?;

    let exported = call(
        &client,
        &IpcRequest::Export {
            zip_path: zip.clone(),
            include_sealed_spine: true,
            passphrase: Some(String::from("湖边第三棵柳树下面")),
        },
    )?;
    assert_eq!(exported["data"]["detail"], "recoverable");
    daemon.shutdown()?;

    // 口令有了之后，根私钥只以封存的样子留在磁盘上；守护进程照样能启动、照样能写。
    let sealed_keys = |home: &PathBuf| -> Result<(), Box<dyn Error>> {
        let keys: serde_json::Value =
            serde_json::from_slice(&fs::read(home.join("identity/keys.json"))?)?;
        assert!(
            keys.get("root_key_hex").is_none(),
            "根私钥不再以明文留着: {keys}"
        );
        assert!(keys.get("root_key_sealed").is_some(), "{keys}");
        assert!(keys.get("root_pubkey_hex").is_some(), "{keys}");
        Ok(())
    };
    sealed_keys(&home_a)?;
    {
        let again = GleanItDaemon::start(DaemonConfig::new(home_a.clone()))?;
        let client_again =
            IpcClient::from_runtime_info(again.runtime_info(), again.ipc_token().to_owned());
        let found = call(
            &client_again,
            &IpcRequest::SeaMemories {
                query: Some(String::from("鸢尾花计划")),
                state: None,
                cursor: None,
                limit: None,
            },
        )?;
        assert_eq!(found["data"]["items"][0]["id"], kept.as_str(), "{found}");
        // 根密钥上了锁：移除设备要口令，口令不对就停在这一步。
        let devices = call(&client_again, &IpcRequest::SeaDevices)?;
        assert_eq!(devices["data"]["needs_passphrase"], true);
        let revoke = |passphrase: &str| IpcRequest::SeaDeviceRevoke {
            device_id: String::from("00000000-0000-4000-8000-000000000000"),
            passphrase: String::from(passphrase),
        };
        assert!(call_err(&client_again, &revoke("湖边第四棵柳树下面"))?.contains("口令不对"));
        assert!(!call_err(&client_again, &revoke("湖边第三棵柳树下面"))?.contains("口令不对"));
    }

    // 人读得懂的那一份。
    let readable = gleanit_spine::read_archive_entry(&zip, "海/往事.md")?.ok_or("可读的往事")?;
    let readable = String::from_utf8(readable)?;
    assert!(readable.contains("鸢尾花计划"), "{readable}");
    assert!(!readable.contains(&erased_text), "抹除的不在导出里");

    // 口令不对打不开；对了，空目录里他原样回来。
    assert!(gleanit_daemon::restore_offline(&home_b, &zip, Some("湖边第四棵柳树下面")).is_err());
    assert!(!home_b.join("identity").exists(), "没恢复成就什么都不留下");
    // 上次恢复到一半断了电：重来一次就好。
    fs::create_dir_all(home_b.join(".restoring/identity"))?;
    fs::write(home_b.join(".restoring/identity/sovereign_state.json"), "{")?;
    let report = gleanit_daemon::restore_offline(&home_b, &zip, Some("湖边第三棵柳树下面"))?;
    assert_eq!(report.agent_name, "青羽");
    assert!(!home_b.join(".restoring").exists());
    assert!(
        gleanit_daemon::restore_offline(&home_b, &zip, Some("湖边第三棵柳树下面")).is_err(),
        "已经有一片海的目录不接受恢复"
    );

    sealed_keys(&home_b)?;
    let restored_state = fs::read_to_string(home_b.join("identity/sovereign_state.json"))?;
    assert!(
        !restored_state.contains(&erased_text),
        "抹除的正文不得留在恢复后的图快照里: {erased_text}"
    );
    let mut daemon_b = GleanItDaemon::start(DaemonConfig::new(home_b.clone()))?;
    let client_b =
        IpcClient::from_runtime_info(daemon_b.runtime_info(), daemon_b.ipc_token().to_owned());
    let found = call(
        &client_b,
        &IpcRequest::SeaMemories {
            query: Some(String::from("鸢尾花计划")),
            state: None,
            cursor: None,
            limit: None,
        },
    )?;
    assert_eq!(found["data"]["items"][0]["id"], kept.as_str(), "{found}");
    assert_eq!(found["data"]["items"][0]["by_owner"], true);
    let everything = call(
        &client_b,
        &IpcRequest::SeaMemories {
            query: None,
            state: Some(String::from("all")),
            cursor: None,
            limit: Some(200),
        },
    )?;
    assert!(
        !everything.to_string().contains(&erased_text),
        "抹除的没有回来"
    );
    daemon_b.shutdown()?;

    // 公开格式：不用口令，在另一个空目录里重新开始；再导出一次，每一行都还在。
    let content = |zip: &PathBuf| -> Result<Vec<String>, Box<dyn Error>> {
        let raw =
            gleanit_spine::read_archive_entry(zip, "open/gleanit.jsonl")?.ok_or("公开格式")?;
        Ok(String::from_utf8(raw)?
            .lines()
            .skip(1)
            // 出厂约束跟着程序走，立下的时间是新的。
            .filter(|line| !line.starts_with(r#"{"type":"constraint""#))
            .map(String::from)
            .collect())
    };
    let original = content(&zip)?;
    assert!(
        !original.join("\n").contains(&erased_text),
        "抹除的不在公开格式里"
    );
    let home_c = home_b.with_extension("open");
    let report = gleanit_daemon::restore_offline(&home_c, &zip, None)?;
    assert_eq!(report.agent_name, "青羽");
    let ids = |home: &PathBuf| -> Result<(String, String), Box<dyn Error>> {
        let state: serde_json::Value =
            serde_json::from_slice(&fs::read(home.join("identity/sovereign_state.json"))?)?;
        Ok((
            state["agent_id"].to_string(),
            state["device_id"].to_string(),
        ))
    };
    assert_ne!(ids(&home_a)?.0, ids(&home_c)?.0, "身份是新的");
    let mut daemon_c = GleanItDaemon::start(DaemonConfig::new(home_c.clone()))?;
    let client_c =
        IpcClient::from_runtime_info(daemon_c.runtime_info(), daemon_c.ipc_token().to_owned());
    let again = home_c.join("again.zip");
    call(
        &client_c,
        &IpcRequest::Export {
            zip_path: again.clone(),
            include_sealed_spine: false,
            passphrase: None,
        },
    )?;
    let (mut before, mut after) = (original, content(&again)?);
    before.sort();
    after.sort();
    assert_eq!(before, after, "读回以后一条不差");
    daemon_c.shutdown()?;

    // 少了一行就不收，什么都不留下。
    let cut = home_c.join("cut.jsonl");
    let raw = gleanit_spine::read_archive_entry(&zip, "open/gleanit.jsonl")?.ok_or("公开格式")?;
    let text = String::from_utf8(raw)?;
    let kept_lines = text.lines().count() - 1;
    fs::write(
        &cut,
        text.lines().take(kept_lines).collect::<Vec<_>>().join("\n"),
    )?;
    let home_d = home_b.with_extension("cut");
    assert!(gleanit_daemon::restore_offline(&home_d, &cut, None).is_err());
    assert!(!home_d.join("identity").exists());
    Ok(())
}

#[test]
fn notes_and_chat_exports_come_in_as_one_batch_and_can_be_taken_back_out() -> TestResult {
    let root = common::temp_root("bring")?;
    let _guard = TempGuard(root.clone());
    let notes = root.join("notes");
    fs::create_dir_all(notes.join("sub"))?;
    fs::write(
        notes.join("项目.md"),
        "# 发布\n鸢尾花计划的发布日定在周四。\n# 数据库\n生产迁移先在预发环境演练。\n",
    )?;
    fs::write(
        notes.join("sub/conversations.json"),
        r#"[{"name":"旅行","chat_messages":[{"sender":"human","text":"我十月去京都，住鸭川附近"},{"sender":"assistant","text":"好的"}]}]"#,
    )?;
    fs::write(notes.join("photo.png"), [0u8, 1, 2])?;
    let daemon = GleanItDaemon::start(DaemonConfig::new(root.join("h")))?;
    let client = IpcClient::from_runtime_info(daemon.runtime_info(), daemon.ipc_token().to_owned());

    let brought = call(
        &client,
        &IpcRequest::ImportNotes {
            paths: vec![notes],
            about_me: false,
        },
    )?;
    assert_eq!(brought["data"]["added"], 3, "{brought}");
    assert_eq!(brought["data"]["files"], 2, "{brought}");
    let batch = brought["data"]["batch_id"]
        .as_str()
        .ok_or("batch")?
        .to_owned();
    let found = call(
        &client,
        &IpcRequest::SeaMemories {
            query: Some(String::from("京都 鸭川")),
            state: None,
            cursor: None,
            limit: None,
        },
    )?;
    let hit = &found["data"]["items"][0];
    assert!(
        hit["text"]
            .as_str()
            .unwrap_or_default()
            .contains("我十月去京都")
    );
    assert!(!hit["text"].as_str().unwrap_or_default().contains("好的"));
    assert_eq!(hit["source"]["kind"], "import");
    assert!(
        hit["source"]["label"]
            .as_str()
            .unwrap_or_default()
            .contains(&batch)
    );

    let undone = call(&client, &IpcRequest::ImportUndo { batch_id: batch })?;
    assert_eq!(undone["data"]["erased"], 3, "{undone}");
    let after = call(
        &client,
        &IpcRequest::SeaMemories {
            query: None,
            state: Some(String::from("all")),
            cursor: None,
            limit: Some(200),
        },
    )?;
    assert!(
        !after.to_string().contains("鸢尾花计划"),
        "整批撤回后一条不剩: {after}"
    );
    Ok(())
}

#[test]
fn the_rhythm_of_his_time_alone_is_set_from_the_governance_surface() -> TestResult {
    let root = common::temp_root("rhythm")?;
    let _guard = TempGuard(root.clone());
    let daemon = GleanItDaemon::start(DaemonConfig::new(root.join("h")))?;
    let client = IpcClient::from_runtime_info(daemon.runtime_info(), daemon.ipc_token().to_owned());

    let before = call(&client, &IpcRequest::SeaSelf)?;
    assert_eq!(before["data"]["lately"]["speak_first"], true, "{before}");
    assert!(before["data"]["lately"]["quiet_hours"].is_null());

    let set = call(
        &client,
        &IpcRequest::SeaRhythmSet {
            speak_first: false,
            quiet_hours: Some((23, 8)),
        },
    )?;
    assert_eq!(set["kind"], "sea_rhythm_set", "{set}");
    assert_eq!(set["data"]["lately"]["speak_first"], false);
    assert_eq!(
        set["data"]["lately"]["quiet_hours"],
        serde_json::json!([23, 8])
    );
    let ledger = fs::read_to_string(root.join("h/reflection/ledger.json"))?;
    assert!(ledger.contains("\"quiet\": true"), "{ledger}");

    let bad = call(
        &client,
        &IpcRequest::SeaRhythmSet {
            speak_first: true,
            quiet_hours: Some((8, 8)),
        },
    );
    assert!(bad.is_err(), "开始与结束是同一个钟点不算时段: {bad:?}");
    Ok(())
}

#[test]
fn a_watched_notes_folder_keeps_flowing_in_and_follows_edits_and_deletions() -> TestResult {
    let root = common::temp_root("watch")?;
    let _guard = TempGuard(root.clone());
    let notes = root.join("vault");
    fs::create_dir_all(&notes)?;
    fs::write(
        notes.join("鸢尾花.md"),
        "# 发布\n鸢尾花计划的发布日定在周四。\n",
    )?;
    fs::write(notes.join("家.md"), "# 阳台\n阳台上的绿萝每周浇一次水。\n")?;
    let daemon = GleanItDaemon::start(DaemonConfig::new(root.join("h")))?;
    let client = IpcClient::from_runtime_info(daemon.runtime_info(), daemon.ipc_token().to_owned());
    let all = |client: &IpcClient| -> Result<String, Box<dyn Error>> {
        Ok(call(
            client,
            &IpcRequest::SeaMemories {
                query: None,
                state: Some(String::from("all")),
                cursor: None,
                limit: Some(200),
            },
        )?
        .to_string())
    };

    let first = call(
        &client,
        &IpcRequest::ImportWatch {
            path: Some(notes.clone()),
            stop: false,
        },
    )?;
    assert_eq!(first["data"]["added"], 2, "{first}");
    assert!(all(&client)?.contains("发布日定在周四"));

    // 没变的不重复带。
    let again = call(
        &client,
        &IpcRequest::ImportWatch {
            path: None,
            stop: false,
        },
    )?;
    assert_eq!(again["data"]["added"], 0, "{again}");
    assert_eq!(again["data"]["updated"], 0, "{again}");

    fs::write(
        notes.join("鸢尾花.md"),
        "# 发布\n鸢尾花计划的发布日改到下周一。\n",
    )?;
    fs::remove_file(notes.join("家.md"))?;
    let changed = call(
        &client,
        &IpcRequest::ImportWatch {
            path: None,
            stop: false,
        },
    )?;
    assert_eq!(changed["data"]["updated"], 1, "{changed}");
    assert_eq!(
        changed["data"]["erased"], 0,
        "第一轮没见到，先不动: {changed}"
    );
    let now = all(&client)?;
    assert!(now.contains("改到下周一"), "{now}");
    assert!(!now.contains("定在周四"), "改了的旧内容不留: {now}");
    assert!(now.contains("绿萝"), "{now}");

    let look = || {
        call(
            &client,
            &IpcRequest::ImportWatch {
                path: None,
                stop: false,
            },
        )
    };
    // 整个目录没挂上：无论看几轮，记忆都在。
    let away = root.join("vault-away");
    fs::rename(&notes, &away)?;
    for _ in 0..3 {
        let report = look()?;
        assert_eq!(report["data"]["erased"], 0, "{report}");
        assert_eq!(
            report["data"]["unavailable"].as_array().map(Vec::len),
            Some(1),
            "{report}"
        );
    }
    // 挂载点还在、里面却空了，也一样。
    fs::create_dir(&notes)?;
    assert_eq!(look()?["data"]["erased"], 0);
    let kept = all(&client)?;
    assert!(
        kept.contains("改到下周一") && kept.contains("绿萝"),
        "{kept}"
    );

    // 回来之后，连续两轮都不在的那一篇才抹除。
    fs::remove_dir(&notes)?;
    fs::rename(&away, &notes)?;
    let gone = look()?;
    assert_eq!(gone["data"]["erased"], 1, "{gone}");
    let now = all(&client)?;
    assert!(!now.contains("绿萝"), "删了的抹除: {now}");
    assert!(now.contains("改到下周一"), "{now}");
    Ok(())
}

/// 亲手写的两处：「我们」的一条，和他的自述。私密词能加能去。
#[test]
fn the_owner_can_write_into_us_and_into_his_about() -> TestResult {
    let root = common::temp_root("gov-write")?;
    let _guard = TempGuard(root.clone());
    let mut daemon = GleanItDaemon::start(DaemonConfig::new(root.join("h")))?;
    let client = IpcClient::from_runtime_info(daemon.runtime_info(), daemon.ipc_token().to_owned());
    common::seed_sea(&client)?;

    let added = call(
        &client,
        &IpcRequest::SeaEntryAdd {
            about: String::from("us"),
            text: String::from("我们约好每次发版之前先一起看一遍变更说明"),
        },
    )?;
    let id = added["data"]["id"].as_str().ok_or("编号")?.to_owned();
    let us = call(&client, &IpcRequest::SeaUs)?;
    let moment = us["data"]["moments"]
        .as_array()
        .and_then(|moments| moments.iter().find(|moment| moment["id"] == id.as_str()))
        .ok_or("「我们」里有这一条")?
        .clone();
    assert_eq!(moment["source"]["kind"], "owner");
    assert!(
        call_err(
            &client,
            &IpcRequest::SeaEntryAdd {
                about: String::from("us"),
                text: String::from("  "),
            }
        )
        .is_ok(),
        "空的写不进去"
    );

    call(
        &client,
        &IpcRequest::SeaSelfWrite {
            about: String::from("我是青羽，说话直接，也肯听人说。"),
        },
    )?;
    let me = call(&client, &IpcRequest::SeaSelf)?;
    let about = me["data"]["identity"]
        .as_array()
        .and_then(|items| {
            items.iter().find(|item| {
                item["text"]
                    .as_str()
                    .is_some_and(|text| text.contains("肯听人说"))
            })
        })
        .ok_or("自述已经改了")?
        .clone();
    assert_eq!(about["source"]["kind"], "owner");
    for value in me["data"]["core_values"].as_array().ok_or("核心")? {
        assert!(value["source"]["label"].is_string(), "问得到来历: {value}");
    }

    let set = |keep| IpcRequest::SeaPrivateTermSet {
        text: String::from("栗子路 8 号"),
        keep,
    };
    assert_eq!(
        call(&client, &set(true))?["data"]["terms"],
        serde_json::json!(["栗子路 8 号"])
    );
    assert_eq!(
        call(&client, &set(false))?["data"]["terms"],
        serde_json::json!([])
    );
    daemon.shutdown()?;
    Ok(())
}

fn copy_tree(from: &std::path::Path, to: &std::path::Path) -> TestResult {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// 4.2.0 写下的家目录（合成数据，钥匙也是为它单独生成的）换上新版本照样打开：
/// 内容一条不少，名字不动，接过的工具沿用原来的范围并标出来，每条都问得到来历。
#[test]
fn a_home_written_by_4_2_0_opens_unchanged() -> TestResult {
    let root = common::temp_root("old-home")?;
    let _guard = TempGuard(root.clone());
    let home = root.join("h");
    copy_tree(
        &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/home_4_2_0"),
        &home,
    )?;
    let mut daemon = GleanItDaemon::start(DaemonConfig::new(home.clone()))?;
    let client = IpcClient::from_runtime_info(daemon.runtime_info(), daemon.ipc_token().to_owned());

    let me = call(&client, &IpcRequest::SeaSelf)?;
    let identity = me["data"]["identity"].to_string();
    assert!(
        identity.contains("青羽") && identity.contains("也肯听人说"),
        "{identity}"
    );
    assert_eq!(me["data"]["temperament"][0]["statement"], "说话直接");
    for list in ["identity", "core_values", "temperament"] {
        for item in me["data"][list].as_array().ok_or(list)? {
            assert!(item["source"]["label"].is_string(), "{item}");
        }
    }
    let baseline = call(&client, &IpcRequest::SeaBaseline)?;
    assert!(
        baseline.to_string().contains("不确定就说不确定"),
        "{baseline}"
    );
    let page = call(
        &client,
        &IpcRequest::SeaMemories {
            query: None,
            state: None,
            cursor: None,
            limit: None,
        },
    )?;
    let items = page["data"]["items"].as_array().ok_or("往事")?;
    for kept in ["鸢尾花计划的发布日是周四", "他们约好发版前先看一遍变更说明"]
    {
        let item = items
            .iter()
            .find(|item| item["text"] == kept)
            .ok_or_else(|| format!("少了「{kept}」: {page}"))?;
        assert!(item["source"]["label"].is_string(), "{item}");
    }

    let hosts = call(&client, &IpcRequest::SeaHosts)?;
    let list = hosts["data"]["hosts"].as_array().ok_or("工具")?;
    let access = |host: &str| {
        list.iter()
            .find(|item| item["host"] == host)
            .map(|item| item["access"].clone())
            .ok_or_else(|| format!("没有 {host}: {hosts}"))
    };
    let claude = access("claude-code")?;
    assert_eq!(claude["origin"], "carried_over");
    for category in ["myself", "about_you", "us", "past", "products", "write"] {
        assert_eq!(claude[category], true, "{category} 不该悄悄断掉");
    }
    assert_eq!(access("codex")?["origin"], "default");
    assert_eq!(access("codex")?["products"], false, "没接过的不沿用");

    // 只标一次：重启之后还是原样，不会把用户拨过的改回去。
    call(
        &client,
        &IpcRequest::SeaHostAccessSet {
            host: String::from("claude-code"),
            category: Some(gleanit_daemon::access::Category::Products),
            allowed: false,
        },
    )?;
    daemon.shutdown()?;
    let mut daemon = GleanItDaemon::start(DaemonConfig::new(home))?;
    let client = IpcClient::from_runtime_info(daemon.runtime_info(), daemon.ipc_token().to_owned());
    let hosts = call(&client, &IpcRequest::SeaHosts)?;
    let claude = &hosts["data"]["hosts"][0]["access"];
    assert_eq!(claude["origin"], "chosen");
    assert_eq!(claude["products"], false);
    daemon.shutdown()?;
    Ok(())
}
