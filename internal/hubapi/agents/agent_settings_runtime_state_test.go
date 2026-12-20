package agents_test

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"reflect"
	"strings"
	"testing"
	"time"

	"github.com/labtether/labtether/internal/agentmgr"
	"github.com/labtether/labtether/internal/agentsettings"
	"github.com/labtether/labtether/internal/assets"
	agentspkg "github.com/labtether/labtether/internal/hubapi/agents"
	"github.com/labtether/labtether/internal/hubapi/testutil"
	"github.com/labtether/labtether/internal/hubapi/testutil/hubdeps"
)

func TestNormalizeAgentSettingValuesRejectsLocalOnlyForHubApply(t *testing.T) {
	t.Parallel()
	if _, err := agentspkg.NormalizeAgentSettingValues(map[string]string{
		agentsettings.SettingKeyTLSSkipVerify: "true",
	}, true); err == nil {
		t.Fatalf("expected local-only setting to be rejected for hub apply")
	}

	values, err := agentspkg.NormalizeAgentSettingValues(map[string]string{
		agentsettings.SettingKeyTLSSkipVerify: "true",
	}, false)
	if err != nil {
		t.Fatalf("expected local-only setting to normalize for local apply, got %v", err)
	}
	if values[agentsettings.SettingKeyTLSSkipVerify] != "true" {
		t.Fatalf("normalized value=%q, want true", values[agentsettings.SettingKeyTLSSkipVerify])
	}
}

func TestPushAgentSettingsApplyIncludesStoredFingerprint(t *testing.T) {
	t.Parallel()
	sut := hubdeps.New(t)
	sut.AgentMgr = agentmgr.NewManager()

	if _, err := sut.AssetStore.UpsertAssetHeartbeat(assets.HeartbeatRequest{
		AssetID: "node-apply",
		Type:    "device",
		Name:    "node-apply",
		Source:  "agent",
		Metadata: map[string]string{
			"agent_device_fingerprint": "fp-expected",
		},
		// This fixture represents an already-verified enrolled identity anchor.
		AllowAgentIdentityRotation: true,
	}); err != nil {
		t.Fatalf("seed asset: %v", err)
	}

	serverConn, clientConn, cleanup := testutil.CreateWSPairForNetworkTest(t)
	defer cleanup()

	sut.AgentMgr.Register(agentmgr.NewAgentConn(serverConn, "node-apply", "linux"))
	defer sut.AgentMgr.Unregister("node-apply")

	done := make(chan agentmgr.Message, 1)
	go func() {
		var outbound agentmgr.Message
		if err := clientConn.ReadJSON(&outbound); err != nil {
			t.Errorf("read outbound settings apply: %v", err)
			return
		}
		done <- outbound
	}()

	sut.AgentsDeps().PushAgentSettingsApply("node-apply", map[string]string{
		agentsettings.SettingKeyLogLevel: "debug",
	})

	select {
	case outbound := <-done:
		if outbound.Type != agentmgr.MsgAgentSettingsApply {
			t.Fatalf("message type=%q, want %q", outbound.Type, agentmgr.MsgAgentSettingsApply)
		}

		var payload agentmgr.AgentSettingsApplyData
		if err := json.Unmarshal(outbound.Data, &payload); err != nil {
			t.Fatalf("decode outbound payload: %v", err)
		}
		if payload.ExpectedFingerprint != "fp-expected" {
			t.Fatalf("expected fingerprint=%q, want fp-expected", payload.ExpectedFingerprint)
		}
		if payload.RequestID == "" || payload.Revision == "" {
			t.Fatalf("expected request and revision IDs, got %+v", payload)
		}
		if payload.Values[agentsettings.SettingKeyLogLevel] != "debug" {
			t.Fatalf("log level=%q, want debug", payload.Values[agentsettings.SettingKeyLogLevel])
		}
	case <-time.After(2 * time.Second):
		t.Fatal("timed out waiting for outbound settings apply")
	}

	state, ok := sut.AgentsDeps().GetAgentSettingsRuntimeState("node-apply")
	if !ok {
		t.Fatalf("expected pending runtime state")
	}
	if state.Status != "pending" {
		t.Fatalf("status=%q, want pending", state.Status)
	}
	if state.Fingerprint != "fp-expected" {
		t.Fatalf("fingerprint=%q, want fp-expected", state.Fingerprint)
	}
	if state.Values[agentsettings.SettingKeyLogLevel] != "debug" {
		t.Fatalf("state log level=%q, want debug", state.Values[agentsettings.SettingKeyLogLevel])
	}
}

func TestAgentSettingsPatchAndResetExcludeLocalOnlyValuesFromApply(t *testing.T) {
	t.Parallel()
	sut := hubdeps.New(t)
	sut.AgentMgr = agentmgr.NewManager()

	serverConn, clientConn, cleanup := testutil.CreateWSPairForNetworkTest(t)
	defer cleanup()
	sut.AgentMgr.Register(agentmgr.NewAgentConn(serverConn, "node-settings-filter", "linux"))
	defer sut.AgentMgr.Unregister("node-settings-filter")

	readApply := func() agentmgr.AgentSettingsApplyData {
		t.Helper()
		_ = clientConn.SetReadDeadline(time.Now().Add(2 * time.Second))
		var outbound agentmgr.Message
		if err := clientConn.ReadJSON(&outbound); err != nil {
			t.Fatalf("read outbound settings apply: %v", err)
		}
		if outbound.Type != agentmgr.MsgAgentSettingsApply {
			t.Fatalf("message type=%q, want %q", outbound.Type, agentmgr.MsgAgentSettingsApply)
		}
		var payload agentmgr.AgentSettingsApplyData
		if err := json.Unmarshal(outbound.Data, &payload); err != nil {
			t.Fatalf("decode settings apply: %v", err)
		}
		for _, localOnlyKey := range []string{
			agentsettings.SettingKeyAllowRemoteOverrides,
			agentsettings.SettingKeyTLSCAFile,
			agentsettings.SettingKeyTLSSkipVerify,
		} {
			if _, exists := payload.Values[localOnlyKey]; exists {
				t.Fatalf("local-only setting %q leaked into remote apply payload: %+v", localOnlyKey, payload.Values)
			}
		}
		return payload
	}

	patchReq := httptest.NewRequest(
		http.MethodPatch,
		"/api/v1/agents/node-settings-filter/settings",
		strings.NewReader(`{"values":{"collect_interval_sec":"11"}}`),
	)
	patchRec := httptest.NewRecorder()
	sut.AgentsDeps().HandleAgentSettingsRoutes(patchRec, patchReq)
	if patchRec.Code != http.StatusOK {
		t.Fatalf("patch status=%d body=%s", patchRec.Code, patchRec.Body.String())
	}
	if got := readApply().Values; !reflect.DeepEqual(got, map[string]string{agentsettings.SettingKeyCollectIntervalSec: "11"}) {
		t.Fatalf("patch pushed %v, want only the patched collect interval", got)
	}

	resetReq := httptest.NewRequest(
		http.MethodPost,
		"/api/v1/agents/node-settings-filter/settings/reset",
		strings.NewReader(`{"keys":["collect_interval_sec"]}`),
	)
	resetRec := httptest.NewRecorder()
	sut.AgentsDeps().HandleAgentSettingsRoutes(resetRec, resetReq)
	if resetRec.Code != http.StatusOK {
		t.Fatalf("reset status=%d body=%s", resetRec.Code, resetRec.Body.String())
	}
	if got := readApply().Values; !reflect.DeepEqual(got, map[string]string{agentsettings.SettingKeyCollectIntervalSec: "10"}) {
		t.Fatalf("reset pushed %v, want only the reset collect interval at its default", got)
	}
}

// Agents save pushed values over their install-time settings, so the push on
// every connect must carry only operator-set values, never built-in defaults.
func TestAgentSettingsConnectPushSendsOnlyOperatorSetValues(t *testing.T) {
	t.Parallel()
	sut := hubdeps.New(t)
	sut.AgentMgr = agentmgr.NewManager()
	if _, err := sut.RuntimeStore.SaveRuntimeSettingOverrides(map[string]string{
		"agent_heartbeat_interval_sec": "45",
	}); err != nil {
		t.Fatalf("save global agent default: %v", err)
	}

	serverConn, clientConn, cleanup := testutil.CreateWSPairForNetworkTest(t)
	defer cleanup()
	conn := agentmgr.NewAgentConn(serverConn, "node-connect-push", "linux")
	sut.AgentMgr.Register(conn)
	defer sut.AgentMgr.Unregister("node-connect-push")

	sut.AgentsDeps().SendAgentSettingsApply(conn)

	_ = clientConn.SetReadDeadline(time.Now().Add(2 * time.Second))
	var outbound agentmgr.Message
	if err := clientConn.ReadJSON(&outbound); err != nil {
		t.Fatalf("read connect settings apply: %v", err)
	}
	var payload agentmgr.AgentSettingsApplyData
	if err := json.Unmarshal(outbound.Data, &payload); err != nil {
		t.Fatalf("decode settings apply: %v", err)
	}
	want := map[string]string{agentsettings.SettingKeyHeartbeatIntervalSec: "45"}
	if !reflect.DeepEqual(payload.Values, want) {
		t.Fatalf("connect push values=%v, want %v", payload.Values, want)
	}
}

func TestProcessAgentSettingsStatePreservesApplyLifecycleForMatchingRevision(t *testing.T) {
	t.Parallel()
	sut := hubdeps.New(t)
	assetID := "node-lifecycle"
	appliedAt := time.Date(2026, 3, 8, 10, 0, 0, 0, time.UTC)
	reportedAt := time.Date(2026, 3, 8, 10, 1, 0, 0, time.UTC)

	tests := []struct {
		name                string
		previous            agentspkg.AgentSettingsRuntimeState
		wantStatus          string
		wantLastError       string
		wantRestartRequired bool
	}{
		{
			name: "applied result survives state report",
			previous: agentspkg.AgentSettingsRuntimeState{
				Status:          "applied",
				Revision:        "rev-1",
				AppliedAt:       appliedAt,
				RestartRequired: true,
				Fingerprint:     "fp-before",
			},
			wantStatus:          "applied",
			wantRestartRequired: true,
		},
		{
			name: "failed result survives state report",
			previous: agentspkg.AgentSettingsRuntimeState{
				Status:          "failed",
				Revision:        "rev-1",
				AppliedAt:       appliedAt,
				LastError:       "fingerprint mismatch",
				RestartRequired: false,
				Fingerprint:     "fp-before",
			},
			wantStatus:    "failed",
			wantLastError: "fingerprint mismatch",
		},
	}

	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			sut.AgentsDeps().SetAgentSettingsRuntimeState(assetID, tt.previous)

			payload, err := json.Marshal(agentmgr.AgentSettingsStateData{
				Revision:             "rev-1",
				Values:               map[string]string{agentsettings.SettingKeyDockerEnabled: "true"},
				Fingerprint:          "fp-after",
				AllowRemoteOverrides: true,
				ReportedAt:           reportedAt.Format(time.RFC3339),
			})
			if err != nil {
				t.Fatalf("marshal state payload: %v", err)
			}

			sut.AgentsDeps().ProcessAgentSettingsState(&agentmgr.AgentConn{AssetID: assetID}, agentmgr.Message{Data: payload})

			state, ok := sut.AgentsDeps().GetAgentSettingsRuntimeState(assetID)
			if !ok {
				t.Fatalf("expected runtime state")
			}
			if state.Status != tt.wantStatus {
				t.Fatalf("status=%q, want %q", state.Status, tt.wantStatus)
			}
			if state.LastError != tt.wantLastError {
				t.Fatalf("last_error=%q, want %q", state.LastError, tt.wantLastError)
			}
			if !state.AppliedAt.Equal(appliedAt) {
				t.Fatalf("applied_at=%v, want %v", state.AppliedAt, appliedAt)
			}
			if state.RestartRequired != tt.wantRestartRequired {
				t.Fatalf("restart_required=%v, want %v", state.RestartRequired, tt.wantRestartRequired)
			}
			if !state.UpdatedAt.Equal(reportedAt) {
				t.Fatalf("updated_at=%v, want %v", state.UpdatedAt, reportedAt)
			}
			if state.Fingerprint != "fp-after" {
				t.Fatalf("fingerprint=%q, want fp-after", state.Fingerprint)
			}
			if !state.AllowRemoteOverrides {
				t.Fatalf("expected allow_remote_overrides=true")
			}
			if state.Values[agentsettings.SettingKeyDockerEnabled] != "true" {
				t.Fatalf("docker_enabled=%q, want true", state.Values[agentsettings.SettingKeyDockerEnabled])
			}
		})
	}
}

func TestBuildAgentSettingsPayloadMarksDriftWhenAgentReportsEmptyValue(t *testing.T) {
	t.Parallel()
	sut := hubdeps.New(t)
	assetID := "node-drift"
	wantTURNURL := "turn:turn.example.com:3478"

	if _, err := sut.RuntimeStore.SaveRuntimeSettingOverrides(map[string]string{
		agentspkg.AgentSettingStoreKey(assetID, agentsettings.SettingKeyWebRTCTURNURL): wantTURNURL,
	}); err != nil {
		t.Fatalf("save runtime override: %v", err)
	}

	sut.AgentsDeps().SetAgentSettingsRuntimeState(assetID, agentspkg.AgentSettingsRuntimeState{
		Status: "reported",
		Values: map[string]string{
			agentsettings.SettingKeyWebRTCTURNURL: "",
		},
	})

	payload, err := sut.AgentsDeps().BuildAgentSettingsPayload(assetID)
	if err != nil {
		t.Fatalf("build payload: %v", err)
	}

	var found agentspkg.AgentSettingEntry
	for _, setting := range payload.Settings {
		if setting.Key == agentsettings.SettingKeyWebRTCTURNURL {
			found = setting
			break
		}
	}
	if found.Key == "" {
		t.Fatalf("expected %s setting in payload", agentsettings.SettingKeyWebRTCTURNURL)
	}
	if found.EffectiveValue != wantTURNURL {
		t.Fatalf("effective_value=%q, want %q", found.EffectiveValue, wantTURNURL)
	}
	if !found.Drift {
		t.Fatalf("expected drift=true when reported empty value differs from desired value")
	}
	if found.Source != "hub-override" {
		t.Fatalf("source=%q, want hub-override", found.Source)
	}
}

// A setting the Hub never set must show what the agent runs with, such as
// docker_enabled=true from the installer, not the Hub's "auto" default.
func TestBuildAgentSettingsPayloadShowsAgentValueForHubUnsetSetting(t *testing.T) {
	t.Parallel()
	sut := hubdeps.New(t)
	sut.AgentsDeps().SetAgentSettingsRuntimeState("node-installed", agentspkg.AgentSettingsRuntimeState{
		Status: "reported",
		Values: map[string]string{agentsettings.SettingKeyDockerEnabled: "true"},
	})
	payload, err := sut.AgentsDeps().BuildAgentSettingsPayload("node-installed")
	if err != nil {
		t.Fatalf("build payload: %v", err)
	}
	for _, setting := range payload.Settings {
		if setting.Key != agentsettings.SettingKeyDockerEnabled {
			continue
		}
		if setting.EffectiveValue != "true" || setting.Source != "agent" || setting.Drift {
			t.Fatalf("docker_enabled effective=%q source=%q drift=%v, want true/agent/false",
				setting.EffectiveValue, setting.Source, setting.Drift)
		}
		return
	}
	t.Fatalf("expected %s setting in payload", agentsettings.SettingKeyDockerEnabled)
}

func TestHandleAgentSettingsHistoryPreservesApplyFailureAfterStateReport(t *testing.T) {
	t.Parallel()
	sut := hubdeps.New(t)
	appliedAt := time.Date(2026, 3, 8, 10, 0, 0, 0, time.UTC)
	reportedAt := time.Date(2026, 3, 8, 10, 1, 0, 0, time.UTC)

	sut.AgentsDeps().SetAgentSettingsRuntimeState("node-history", agentspkg.AgentSettingsRuntimeState{
		Status:    "failed",
		Revision:  "rev-2",
		LastError: "fingerprint mismatch",
		AppliedAt: appliedAt,
	})

	payload, err := json.Marshal(agentmgr.AgentSettingsStateData{
		Revision:   "rev-2",
		Values:     map[string]string{agentsettings.SettingKeyLogLevel: "info"},
		ReportedAt: reportedAt.Format(time.RFC3339),
	})
	if err != nil {
		t.Fatalf("marshal state payload: %v", err)
	}
	sut.AgentsDeps().ProcessAgentSettingsState(&agentmgr.AgentConn{AssetID: "node-history"}, agentmgr.Message{Data: payload})

	req := httptest.NewRequest(http.MethodGet, "/api/v1/agents/node-history/settings/history", nil)
	rec := httptest.NewRecorder()
	sut.AgentsDeps().HandleAgentSettingsHistory(rec, req, "node-history")

	if rec.Code != http.StatusOK {
		t.Fatalf("status=%d body=%s", rec.Code, rec.Body.String())
	}
	body := rec.Body.String()
	if !strings.Contains(body, `"status":"failed"`) {
		t.Fatalf("expected failed status in history payload, got %s", body)
	}
	if !strings.Contains(body, `"last_error":"fingerprint mismatch"`) {
		t.Fatalf("expected last_error in history payload, got %s", body)
	}
	if !strings.Contains(body, `"applied_at":"2026-03-08T10:00:00Z"`) {
		t.Fatalf("expected applied_at in history payload, got %s", body)
	}
}
