package agents_test

import (
	"bytes"
	"net/http"
	"net/http/httptest"
	"runtime/debug"
	"strings"
	"testing"

	"github.com/labtether/labtether/internal/agentmgr"
	"github.com/labtether/labtether/internal/agentsettings"
	agentspkg "github.com/labtether/labtether/internal/hubapi/agents"
	"github.com/labtether/labtether/internal/hubapi/testutil/hubdeps"
	"github.com/labtether/labtether/internal/runtimesettings"
)

func TestAgentSettingGlobalDefaultKeyServiceDiscoveryMappings(t *testing.T) {
	t.Parallel()
	tests := []struct {
		key  string
		want string
	}{
		{agentsettings.SettingKeyServicesDiscoveryDockerEnabled, runtimesettings.KeyServicesDiscoveryDefaultDockerEnabled},
		{agentsettings.SettingKeyServicesDiscoveryProxyEnabled, runtimesettings.KeyServicesDiscoveryDefaultProxyEnabled},
		{agentsettings.SettingKeyServicesDiscoveryProxyTraefikEnabled, runtimesettings.KeyServicesDiscoveryDefaultProxyTraefikEnabled},
		{agentsettings.SettingKeyServicesDiscoveryProxyCaddyEnabled, runtimesettings.KeyServicesDiscoveryDefaultProxyCaddyEnabled},
		{agentsettings.SettingKeyServicesDiscoveryProxyNPMEnabled, runtimesettings.KeyServicesDiscoveryDefaultProxyNPMEnabled},
		{agentsettings.SettingKeyServicesDiscoveryPortScanEnabled, runtimesettings.KeyServicesDiscoveryDefaultPortScanEnabled},
		{agentsettings.SettingKeyServicesDiscoveryPortScanIncludeListening, runtimesettings.KeyServicesDiscoveryDefaultPortScanIncludeListening},
		{agentsettings.SettingKeyServicesDiscoveryPortScanPorts, runtimesettings.KeyServicesDiscoveryDefaultPortScanPorts},
		{agentsettings.SettingKeyServicesDiscoveryLANScanEnabled, runtimesettings.KeyServicesDiscoveryDefaultLANScanEnabled},
		{agentsettings.SettingKeyServicesDiscoveryLANScanCIDRs, runtimesettings.KeyServicesDiscoveryDefaultLANScanCIDRs},
		{agentsettings.SettingKeyServicesDiscoveryLANScanPorts, runtimesettings.KeyServicesDiscoveryDefaultLANScanPorts},
		{agentsettings.SettingKeyServicesDiscoveryLANScanMaxHosts, runtimesettings.KeyServicesDiscoveryDefaultLANScanMaxHosts},
	}

	for _, tt := range tests {
		got, ok := agentspkg.AgentSettingGlobalDefaultKey(tt.key)
		if !ok {
			t.Fatalf("expected mapping for %s", tt.key)
		}
		if got != tt.want {
			t.Fatalf("agentSettingGlobalDefaultKey(%s) = %s; want %s", tt.key, got, tt.want)
		}
	}
}

func TestHandleAgentSettingsUpdateAgentInvalidPayload(t *testing.T) {
	t.Parallel()
	sut := hubdeps.New(t)
	sut.AgentMgr = agentmgr.NewManager()

	req := httptest.NewRequest(http.MethodPost, "/api/v1/agents/node-1/settings/update-agent", bytes.NewBufferString("{"))
	rec := httptest.NewRecorder()
	sut.AgentsDeps().HandleAgentSettingsRoutes(rec, req)

	if rec.Code != http.StatusBadRequest {
		t.Fatalf("expected 400 for invalid payload, got %d", rec.Code)
	}
}

func TestHandleAgentSettingsUpdateAgentRequiresConnectedAgent(t *testing.T) {
	t.Parallel()
	sut := hubdeps.New(t)
	sut.AgentMgr = agentmgr.NewManager()

	req := httptest.NewRequest(http.MethodPost, "/api/v1/agents/node-1/settings/update-agent", bytes.NewBufferString(`{"force":true}`))
	rec := httptest.NewRecorder()
	sut.AgentsDeps().HandleAgentSettingsRoutes(rec, req)

	if rec.Code != http.StatusConflict {
		t.Fatalf("expected 409 when agent is disconnected, got %d", rec.Code)
	}
	if !strings.Contains(strings.ToLower(rec.Body.String()), "connected") {
		t.Fatalf("expected connected-agent error, got %s", rec.Body.String())
	}
}

func TestHandleAgentSettingsUpdateAgentRequiresAgentManager(t *testing.T) {
	t.Parallel()
	sut := hubdeps.New(t)
	sut.AgentMgr = nil

	req := httptest.NewRequest(http.MethodPost, "/api/v1/agents/node-1/settings/update-agent", bytes.NewBufferString(`{"force":false}`))
	rec := httptest.NewRecorder()
	sut.AgentsDeps().HandleAgentSettingsRoutes(rec, req)

	if rec.Code != http.StatusServiceUnavailable {
		t.Fatalf("expected 503 when agent manager is unavailable, got %d", rec.Code)
	}
}

func TestHandleAgentSettingsRoutesRejectsExtraPathSegments(t *testing.T) {
	t.Parallel()
	sut := hubdeps.New(t)
	sut.AgentMgr = agentmgr.NewManager()

	req := httptest.NewRequest(http.MethodPost, "/api/v1/agents/node-1/settings/update-agent/extra", bytes.NewBufferString(`{"force":true}`))
	rec := httptest.NewRecorder()
	sut.AgentsDeps().HandleAgentSettingsRoutes(rec, req)

	if rec.Code != http.StatusNotFound {
		t.Fatalf("expected 404 for extra path segments, got %d", rec.Code)
	}
}

func TestDetermineAgentVersionStatus(t *testing.T) {
	t.Parallel()
	if got := agentspkg.DetermineAgentVersionStatus("", "v1.2.3"); got != "unknown" {
		t.Fatalf("expected unknown when current is empty, got %q", got)
	}
	if got := agentspkg.DetermineAgentVersionStatus("v1.2.3", ""); got != "unknown" {
		t.Fatalf("expected unknown when latest is empty, got %q", got)
	}
	if got := agentspkg.DetermineAgentVersionStatus("v1.2.3", "v1.2.3"); got != "up_to_date" {
		t.Fatalf("expected up_to_date, got %q", got)
	}
	if got := agentspkg.DetermineAgentVersionStatus("v1.2.2", "v1.2.3"); got != "update_available" {
		t.Fatalf("expected update_available, got %q", got)
	}
}

func TestNormalizeAgentReleaseOS(t *testing.T) {
	t.Parallel()
	cases := map[string]string{
		"linux":   "linux",
		"darwin":  "darwin",
		"macOS":   "darwin",
		"windows": "windows",
		"plan9":   "",
		"":        "",
	}
	for input, want := range cases {
		if got := agentspkg.NormalizeAgentReleaseOS(input); got != want {
			t.Fatalf("normalizeAgentReleaseOS(%q)=%q, want %q", input, got, want)
		}
	}
}

func TestNormalizeAgentReleaseArch(t *testing.T) {
	t.Parallel()
	cases := map[string]string{
		"amd64":   "amd64",
		"x86_64":  "amd64",
		"x64":     "amd64",
		"arm64":   "arm64",
		"aarch64": "arm64",
		"386":     "",
		"":        "",
	}
	for input, want := range cases {
		if got := agentspkg.NormalizeAgentReleaseArch(input); got != want {
			t.Fatalf("normalizeAgentReleaseArch(%q)=%q, want %q", input, got, want)
		}
	}
}

func TestAgentVersionFromBuildInfo(t *testing.T) {
	t.Parallel()
	t.Run("prefers semantic version", func(t *testing.T) {
		got := agentspkg.AgentVersionFromBuildInfo("v1.2.3", nil)
		if got != "v1.2.3" {
			t.Fatalf("agentVersionFromBuildInfo() = %q, want %q", got, "v1.2.3")
		}
	})

	t.Run("falls back to vcs revision", func(t *testing.T) {
		got := agentspkg.AgentVersionFromBuildInfo("(devel)", []debug.BuildSetting{
			{Key: "vcs.revision", Value: "0123456789abcdef0123456789abcdef01234567"},
			{Key: "vcs.modified", Value: "false"},
		})
		if got != "git:0123456789ab" {
			t.Fatalf("agentVersionFromBuildInfo() = %q, want %q", got, "git:0123456789ab")
		}
	})

	t.Run("includes dirty suffix", func(t *testing.T) {
		got := agentspkg.AgentVersionFromBuildInfo("", []debug.BuildSetting{
			{Key: "vcs.revision", Value: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},
			{Key: "vcs.modified", Value: "true"},
		})
		if got != "git:aaaaaaaaaaaa-dirty" {
			t.Fatalf("agentVersionFromBuildInfo() = %q, want %q", got, "git:aaaaaaaaaaaa-dirty")
		}
	})

	t.Run("returns empty when unavailable", func(t *testing.T) {
		got := agentspkg.AgentVersionFromBuildInfo("(devel)", []debug.BuildSetting{})
		if got != "" {
			t.Fatalf("agentVersionFromBuildInfo() = %q, want empty", got)
		}
	})
}
