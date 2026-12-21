//! JavaScript bindings. One `IceAgePlayground` per browser tab; it owns that tab's state.
//!
//! ```js
//! import init, { IceAgePlayground } from "./iceage_playground.js";
//! await init();
//! const pg = new IceAgePlayground("acme");
//! const res = JSON.parse(pg.handle("GET", "/api/prs", "", JSON.stringify({ subject: "bob" })));
//! // res = { status: 200, body: [...] }
//! ```

use wasm_bindgen::prelude::*;

use crate::engine::Playground;

#[wasm_bindgen]
pub struct IceAgePlayground {
    inner: Playground,
}

fn js_err(e: iceage_core::IceAgeError) -> JsValue {
    JsValue::from_str(&e.to_string())
}

#[wasm_bindgen]
impl IceAgePlayground {
    /// A fresh playground seeded with `scenario` (`"acme"` or `"starter"`).
    #[wasm_bindgen(constructor)]
    pub fn new(scenario: &str) -> Result<IceAgePlayground, JsValue> {
        Ok(Self {
            inner: Playground::new(scenario).map_err(js_err)?,
        })
    }

    /// A playground restored from an exported state document (a fork: changes stay in this tab).
    #[wasm_bindgen(js_name = fromState)]
    pub fn from_state(state_json: &str) -> Result<IceAgePlayground, JsValue> {
        let state = crate::import_state_json(state_json).map_err(js_err)?;
        Ok(Self {
            inner: Playground::from_state(state),
        })
    }

    /// Handle one API request. Returns `{"status": <u16>, "body": <json>}` as a JSON string.
    pub fn handle(&mut self, method: &str, path: &str, body: &str, actor: &str) -> String {
        let r = self.inner.handle(method, path, body, actor);
        serde_json::json!({ "status": r.status, "body": r.body }).to_string()
    }

    /// Export this tab's state as JSON (for sessionStorage or a share link).
    #[wasm_bindgen(js_name = exportState)]
    pub fn export_state(&self) -> Result<String, JsValue> {
        crate::export_state_json(&self.inner.state).map_err(js_err)
    }

    /// Replace this tab's state with an imported copy.
    #[wasm_bindgen(js_name = importState)]
    pub fn import_state(&mut self, state_json: &str) -> Result<(), JsValue> {
        self.inner.state = crate::import_state_json(state_json).map_err(js_err)?;
        Ok(())
    }

    /// Reset to a freshly seeded scenario. Returns the seed summary as JSON.
    pub fn reset(&mut self, scenario: &str) -> Result<String, JsValue> {
        let v = self.inner.reset_to(scenario, None).map_err(js_err)?;
        Ok(v.to_string())
    }

    /// The scenario currently loaded.
    pub fn scenario(&self) -> String {
        self.inner.state.scenario.clone()
    }
}
