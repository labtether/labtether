package main

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/labtether/labtether/internal/agentmgr"
	"github.com/labtether/labtether/internal/apiv2"
	"github.com/labtether/labtether/internal/assets"
	"github.com/labtether/labtether/internal/audit"
	"github.com/labtether/labtether/internal/groupmaintenance"
	"github.com/labtether/labtether/internal/hubapi/testutil"
	"github.com/labtether/labtether/internal/powercontrol"
)

// powerTestSender stands in for the agent manager. A connected one hands out
// a real WebSocket connection; its agent end counts each action and passes
// it to onSend with the agent it came to, and runs nothing.
type powerTestSender struct {
	peer   *testutil.AgentPeer // nil: the agent is not connected
	onSend func(*testutil.AgentPeer, agentmgr.Message)
	sentCh chan agentmgr.Message
	mu     sync.Mutex // guards onSend and count
	count  int
}

func offlinePowerSender(*testing.T) *powerTestSender { return &powerTestSender{} }

// connectedPowerSender connects node-1's agent. sentCh may be nil.
func connectedPowerSender(t *testing.T, sentCh chan agentmgr.Message) *powerTestSender {
	s := &powerTestSender{peer: testutil.NewAgentPeer(t, "node-1"), sentCh: sentCh}
	go func() {
		for msg := range s.peer.Sent() {
			s.mu.Lock()
			s.count++
			onSend := s.onSend
			s.mu.Unlock()
			if s.sentCh != nil {
				select {
				case s.sentCh <- msg:
				default:
				}
			}
			if onSend != nil {
				onSend(s.peer, msg)
			}
		}
	}()
	return s
}

func (s *powerTestSender) respond(onSend func(*testutil.AgentPeer, agentmgr.Message)) *powerTestSender {
	s.mu.Lock()
	s.onSend = onSend
	s.mu.Unlock()
	return s
}

func (s *powerTestSender) Get(string) (*agentmgr.AgentConn, bool) {
	if s.peer == nil {
		return nil, false
	}
	return s.peer.Conn, true
}

func (s *powerTestSender) sends() int {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.count
}

func installPowerResponder(t *testing.T, sut *apiServer, status agentmgr.PowerResultStatus, code agentmgr.PowerResultCode) *powerTestSender {
	t.Helper()
	sender := connectedPowerSender(t, nil)
	coordinator := powercontrol.New(sender, 50*time.Millisecond)
	sender.respond(func(peer *testutil.AgentPeer, msg agentmgr.Message) {
		var action agentmgr.PowerActionData
		if err := json.Unmarshal(msg.Data, &action); err != nil {
			t.Errorf("decode outbound action: %v", err)
		}
		result := agentmgr.PowerResultData{
			RequestID: action.RequestID,
			AssetID:   action.AssetID,
			Action:    action.Action,
			Status:    status,
			Code:      code,
		}
		if status == agentmgr.PowerResultAccepted {
			result.Message = "operating system accepted power action"
		} else {
			result.Message = "power action was not accepted"
		}
		raw, err := json.Marshal(result)
		if err != nil {
			t.Errorf("encode result: %v", err)
		}
		if !coordinator.HandleResult(peer.Conn, agentmgr.Message{Type: agentmgr.MsgPowerResult, ID: action.RequestID, Data: raw}) {
			t.Error("result was not delivered")
		}
	})
	sut.powerCoordinator = coordinator
	return sender
}

func powerRequest(method, path string, scopes, allowed []string) *http.Request {
	req := httptest.NewRequest(method, path, nil)
	ctx := contextWithPrincipal(req.Context(), "operator-1", "operator")
	ctx = apiv2.ContextWithScopes(ctx, scopes)
	ctx = apiv2.ContextWithAllowedAssets(ctx, allowed)
	return req.WithContext(ctx)
}

func TestV2PowerActionRequiresAgentAcceptanceAndAudits(t *testing.T) {
	t.Parallel()
	sut := newTestAPIServer(t)
	installPowerResponder(t, sut, agentmgr.PowerResultAccepted, "")

	req := powerRequest(http.MethodPost, "/api/v2/assets/node-1/reboot", nil, nil)
	rec := httptest.NewRecorder()
	sut.handleV2AssetReboot(rec, req, "node-1")

	if rec.Code != http.StatusAccepted {
		t.Fatalf("status=%d body=%s", rec.Code, rec.Body.String())
	}
	var body struct {
		Data map[string]string `json:"data"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &body); err != nil {
		t.Fatalf("decode response: %v", err)
	}
	if body.Data["status"] != "rebooting" || body.Data["asset_id"] != "node-1" || !strings.HasPrefix(body.Data["request_id"], "power_") {
		t.Fatalf("unexpected body: %+v", body)
	}

	events, err := sut.auditStore.List(10, 0)
	if err != nil {
		t.Fatalf("list audit: %v", err)
	}
	if len(events) != 1 || events[0].Type != "asset.power" || events[0].Decision != "accepted" || events[0].Target != "node-1" {
		t.Fatalf("unexpected audit events: %+v", events)
	}
	if events[0].Details["action"] != "reboot" || events[0].Details["agent_status"] != "accepted" {
		t.Fatalf("unexpected audit details: %+v", events[0].Details)
	}
}

func TestV2PowerActionMapsTypedFailuresToNon2xx(t *testing.T) {
	t.Parallel()
	tests := []struct {
		name       string
		status     agentmgr.PowerResultStatus
		code       agentmgr.PowerResultCode
		wantStatus int
		wantCode   string
	}{
		{"unsupported", agentmgr.PowerResultUnsupported, agentmgr.PowerResultCodeUnsupportedPlatform, http.StatusUnprocessableEntity, "power_unsupported"},
		{"rejected", agentmgr.PowerResultRejected, agentmgr.PowerResultCodeCapabilityDenied, http.StatusConflict, "power_rejected"},
		{"failed", agentmgr.PowerResultFailed, agentmgr.PowerResultCodeExecutionFailed, http.StatusBadGateway, "power_execution_failed"},
	}

	for _, tc := range tests {
		t.Run(tc.name, func(t *testing.T) {
			sut := newTestAPIServer(t)
			installPowerResponder(t, sut, tc.status, tc.code)
			rec := httptest.NewRecorder()
			sut.handleV2AssetShutdown(rec, powerRequest(http.MethodPost, "/api/v2/assets/node-1/shutdown", nil, nil), "node-1")
			if rec.Code != tc.wantStatus || !strings.Contains(rec.Body.String(), tc.wantCode) {
				t.Fatalf("status=%d body=%s, want %d/%s", rec.Code, rec.Body.String(), tc.wantStatus, tc.wantCode)
			}
		})
	}
}

// An offline device says its agent is not connected (409); an ID that names
// no device says so (404) instead of blaming an agent that never existed.
func TestV2PowerActionOfflineDeliveryAndTimeoutNeverSucceed(t *testing.T) {
	t.Parallel()
	tests := []struct {
		name       string
		device     string
		sender     func(*testing.T) *powerTestSender
		timeout    time.Duration
		wantStatus int
		wantCode   string
	}{
		{"offline", "node-1", offlinePowerSender, time.Second, http.StatusConflict, "agent is not connected"},
		{"unknown device", "node-missing", offlinePowerSender, time.Second, http.StatusNotFound, "device not found"},
		{"send failed", "node-1", func(t *testing.T) *powerTestSender {
			s := connectedPowerSender(t, nil)
			s.peer.Conn.Close() // stays node-1's connection; every send fails
			return s
		}, time.Second, http.StatusBadGateway, "power_delivery_failed"},
		{"timeout", "node-1", func(t *testing.T) *powerTestSender { return connectedPowerSender(t, nil) },
			10 * time.Millisecond, http.StatusGatewayTimeout, "power_timed_out"},
		// The connection the action went out on closes during the wait, as
		// it does when the device goes down: still a timeout, never offline.
		{"agent disconnects", "node-1", func(t *testing.T) *powerTestSender {
			return connectedPowerSender(t, nil).respond(func(peer *testutil.AgentPeer, _ agentmgr.Message) {
				peer.Manager.UnregisterIfMatch("node-1", peer.Conn)
			})
		}, 10 * time.Millisecond, http.StatusGatewayTimeout, "power_timed_out"},
	}
	for _, tc := range tests {
		t.Run(tc.name, func(t *testing.T) {
			sut := newTestAPIServer(t)
			if _, err := sut.assetStore.UpsertAssetHeartbeat(assets.HeartbeatRequest{AssetID: "node-1", Status: "online"}); err != nil {
				t.Fatalf("seed asset: %v", err)
			}
			sut.powerCoordinator = powercontrol.New(tc.sender(t), tc.timeout)
			rec := httptest.NewRecorder()
			sut.handleV2AssetReboot(rec, powerRequest(http.MethodPost, "/api/v2/assets/"+tc.device+"/reboot", nil, nil), tc.device)
			if rec.Code != tc.wantStatus || !strings.Contains(rec.Body.String(), tc.wantCode) {
				t.Fatalf("status=%d body=%s, want %d/%s", rec.Code, rec.Body.String(), tc.wantStatus, tc.wantCode)
			}
		})
	}
}

func TestV2PowerActionReturnsTooManyRequestsAtGlobalAdmissionLimit(t *testing.T) {
	t.Parallel()
	sut := newTestAPIServer(t)
	sender := connectedPowerSender(t, make(chan agentmgr.Message, 1))
	coordinator := powercontrol.NewWithLimit(sender, time.Second, 1)
	sut.powerCoordinator = coordinator

	firstCtx, cancelFirst := context.WithCancel(context.Background())
	defer cancelFirst()
	firstDone := make(chan error, 1)
	go func() {
		_, err := coordinator.Execute(firstCtx, "node-1", agentmgr.PowerActionReboot)
		firstDone <- err
	}()
	select {
	case <-sender.sentCh:
	case <-time.After(time.Second):
		t.Fatal("first action was not sent")
	}

	rec := httptest.NewRecorder()
	sut.handleV2AssetShutdown(rec, powerRequest(http.MethodPost, "/api/v2/assets/node-2/shutdown", nil, nil), "node-2")
	if rec.Code != http.StatusTooManyRequests || !strings.Contains(rec.Body.String(), "power_busy") {
		t.Fatalf("status=%d body=%s, want 429/power_busy", rec.Code, rec.Body.String())
	}

	cancelFirst()
	select {
	case err := <-firstDone:
		if powercontrol.KindOf(err) != powercontrol.ErrorCanceled {
			t.Fatalf("first action kind=%q err=%v", powercontrol.KindOf(err), err)
		}
	case <-time.After(time.Second):
		t.Fatal("first action did not finish after cancellation")
	}
}

func TestV2PowerActionEnforcesScopeAssetAllowlistAndRateLimit(t *testing.T) {
	t.Parallel()
	t.Run("scope", func(t *testing.T) {
		sut := newTestAPIServer(t)
		sender := installPowerResponder(t, sut, agentmgr.PowerResultAccepted, "")
		rec := httptest.NewRecorder()
		sut.handleV2AssetReboot(rec, powerRequest(http.MethodPost, "/api/v2/assets/node-1/reboot", []string{"assets:read"}, nil), "node-1")
		if rec.Code != http.StatusForbidden || sender.sends() != 0 {
			t.Fatalf("status=%d sends=%d body=%s", rec.Code, sender.sends(), rec.Body.String())
		}
	})

	t.Run("asset allowlist", func(t *testing.T) {
		sut := newTestAPIServer(t)
		sender := installPowerResponder(t, sut, agentmgr.PowerResultAccepted, "")
		rec := httptest.NewRecorder()
		sut.handleV2AssetReboot(rec, powerRequest(http.MethodPost, "/api/v2/assets/node-1/reboot", []string{"assets:power"}, []string{"node-2"}), "node-1")
		if rec.Code != http.StatusForbidden || sender.sends() != 0 {
			t.Fatalf("status=%d sends=%d body=%s", rec.Code, sender.sends(), rec.Body.String())
		}
	})

	t.Run("rate limit", func(t *testing.T) {
		sut := newTestAPIServer(t)
		sender := installPowerResponder(t, sut, agentmgr.PowerResultAccepted, "")
		for i := 0; i < powerActionRateLimit; i++ {
			rec := httptest.NewRecorder()
			sut.handleV2AssetReboot(rec, powerRequest(http.MethodPost, "/api/v2/assets/node-1/reboot", nil, nil), "node-1")
			if rec.Code != http.StatusAccepted {
				t.Fatalf("request %d status=%d body=%s", i, rec.Code, rec.Body.String())
			}
		}
		rec := httptest.NewRecorder()
		sut.handleV2AssetReboot(rec, powerRequest(http.MethodPost, "/api/v2/assets/node-1/reboot", nil, nil), "node-1")
		if rec.Code != http.StatusTooManyRequests || sender.sends() != powerActionRateLimit {
			t.Fatalf("status=%d sends=%d body=%s", rec.Code, sender.sends(), rec.Body.String())
		}
	})
}

func TestV2PowerActionMaintenanceBlockPreventsAgentDispatch(t *testing.T) {
	t.Parallel()
	sut := newTestAPIServer(t)
	sut.groupMaintenanceStore = &maintenanceOnlyGroupMaintenanceStore{}
	sender := installPowerResponder(t, sut, agentmgr.PowerResultAccepted, "")
	groupID := mustCreateGroup(t, sut, "Power Maintenance", "power-maintenance")
	if _, err := sut.assetStore.UpsertAssetHeartbeat(assets.HeartbeatRequest{
		AssetID: "node-1",
		GroupID: groupID,
		Status:  "online",
	}); err != nil {
		t.Fatalf("seed asset: %v", err)
	}
	if _, err := sut.groupMaintenanceStore.CreateGroupMaintenanceWindow(groupID, groupmaintenance.CreateMaintenanceWindowRequest{
		Name:         "Block power",
		StartAt:      time.Now().UTC().Add(-time.Minute),
		EndAt:        time.Now().UTC().Add(time.Minute),
		BlockActions: true,
	}); err != nil {
		t.Fatalf("create maintenance window: %v", err)
	}

	recorder := httptest.NewRecorder()
	sut.handleV2AssetReboot(recorder, powerRequest(http.MethodPost, "/api/v2/assets/node-1/reboot", nil, nil), "node-1")

	if recorder.Code != http.StatusLocked || !strings.Contains(recorder.Body.String(), "maintenance_blocked") {
		t.Fatalf("status=%d body=%s, want 423/maintenance_blocked", recorder.Code, recorder.Body.String())
	}
	if sender.sends() != 0 {
		t.Fatalf("agent sends = %d, want zero", sender.sends())
	}
	events, err := sut.auditStore.List(10, 0)
	if err != nil {
		t.Fatalf("list audit events: %v", err)
	}
	// The group made for this test writes its own "group.created" row.
	var power []audit.Event
	for _, event := range events {
		if event.Type == "asset.power" {
			power = append(power, event)
		}
	}
	if len(power) != 1 || power[0].Decision != "denied" || power[0].Reason != "maintenance_blocked" {
		t.Fatalf("unexpected power audit events: %+v", events)
	}
}

func TestPowerResultIsRegisteredInWebSocketRouter(t *testing.T) {
	t.Parallel()
	sut := newTestAPIServer(t)
	if _, ok := sut.buildWSRouter()[agentmgr.MsgPowerResult]; !ok {
		t.Fatal("power.result handler missing from websocket router")
	}
}
