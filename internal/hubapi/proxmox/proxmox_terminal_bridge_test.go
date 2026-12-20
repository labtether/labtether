package proxmox_test

import (
	"errors"
	"github.com/gorilla/websocket"
	proxmoxpkg "github.com/labtether/labtether/internal/hubapi/proxmox"
	"github.com/labtether/labtether/internal/hubapi/testutil"
	"io"
	"sync"
	"testing"
	"time"
)

func TestBridgeWebSocketPairAndBridgeProxmoxTerminal(t *testing.T) {
	browserServerConn, browserClientConn, browserCleanup := testutil.NewWebSocketPair(t)
	defer browserCleanup()
	upstreamServerConn, upstreamClientConn, upstreamCleanup := testutil.NewWebSocketPair(t)
	defer upstreamCleanup()

	go proxmoxpkg.BridgeWebSocketPair(browserServerConn, upstreamServerConn)

	if err := browserClientConn.WriteMessage(websocket.TextMessage, []byte("hello-upstream")); err != nil {
		t.Fatalf("failed to write browser->upstream message: %v", err)
	}
	_ = upstreamClientConn.SetReadDeadline(time.Now().Add(2 * time.Second))
	_, payload, err := upstreamClientConn.ReadMessage()
	if err != nil {
		t.Fatalf("failed to read upstream message: %v", err)
	}
	if string(payload) != "hello-upstream" {
		t.Fatalf("unexpected upstream payload: %q", string(payload))
	}

	if err := upstreamClientConn.WriteMessage(websocket.BinaryMessage, []byte("hello-browser")); err != nil {
		t.Fatalf("failed to write upstream->browser message: %v", err)
	}
	_ = browserClientConn.SetReadDeadline(time.Now().Add(2 * time.Second))
	_, payload, err = browserClientConn.ReadMessage()
	if err != nil {
		t.Fatalf("failed to read browser message: %v", err)
	}
	if string(payload) != "hello-browser" {
		t.Fatalf("unexpected browser payload: %q", string(payload))
	}

	bridgeBrowserServerConn, bridgeBrowserClientConn, bridgeBrowserCleanup := testutil.NewWebSocketPair(t)
	defer bridgeBrowserCleanup()
	bridgeUpstreamServerConn, bridgeUpstreamClientConn, bridgeUpstreamCleanup := testutil.NewWebSocketPair(t)
	defer bridgeUpstreamCleanup()

	go proxmoxpkg.BridgeProxmoxTerminal(bridgeBrowserServerConn, bridgeUpstreamServerConn)

	if err := bridgeUpstreamClientConn.WriteMessage(websocket.BinaryMessage, []byte("proxmox-output")); err != nil {
		t.Fatalf("failed to write proxmox output: %v", err)
	}
	_ = bridgeBrowserClientConn.SetReadDeadline(time.Now().Add(2 * time.Second))
	_, payload, err = bridgeBrowserClientConn.ReadMessage()
	if err != nil {
		t.Fatalf("failed to read browser terminal output: %v", err)
	}
	if string(payload) != "proxmox-output" {
		t.Fatalf("unexpected proxmox output payload: %q", string(payload))
	}

	if err := bridgeBrowserClientConn.WriteMessage(websocket.TextMessage, []byte(`{"type":"resize","cols":100,"rows":40}`)); err != nil {
		t.Fatalf("failed to write resize control message: %v", err)
	}
	_ = bridgeUpstreamClientConn.SetReadDeadline(time.Now().Add(2 * time.Second))
	_, payload, err = bridgeUpstreamClientConn.ReadMessage()
	if err != nil {
		t.Fatalf("failed to read translated resize message: %v", err)
	}
	if string(payload) != "1:100:40:" {
		t.Fatalf("unexpected translated resize payload: %q", string(payload))
	}

	if err := bridgeBrowserClientConn.WriteMessage(websocket.TextMessage, []byte(`{"type":"input","data":"ls\n"}`)); err != nil {
		t.Fatalf("failed to write input control message: %v", err)
	}
	_ = bridgeUpstreamClientConn.SetReadDeadline(time.Now().Add(2 * time.Second))
	_, payload, err = bridgeUpstreamClientConn.ReadMessage()
	if err != nil {
		t.Fatalf("failed to read translated input message: %v", err)
	}
	if string(payload) != "0:3:ls\n" {
		t.Fatalf("unexpected translated input payload: %q", string(payload))
	}
}

func TestBridgeProxmoxTerminalKeepalivePing(t *testing.T) {
	bridgeBrowserServerConn, bridgeBrowserClientConn, bridgeBrowserCleanup := testutil.NewWebSocketPair(t)
	defer bridgeBrowserCleanup()
	bridgeUpstreamServerConn, bridgeUpstreamClientConn, bridgeUpstreamCleanup := testutil.NewWebSocketPair(t)
	defer bridgeUpstreamCleanup()

	setProxmoxTerminalKeepaliveIntervalForTest(t, 20*time.Millisecond)

	go proxmoxpkg.BridgeProxmoxTerminal(bridgeBrowserServerConn, bridgeUpstreamServerConn)

	_ = bridgeUpstreamClientConn.SetReadDeadline(time.Now().Add(500 * time.Millisecond))
	_, payload, err := bridgeUpstreamClientConn.ReadMessage()
	if err != nil {
		t.Fatalf("failed to read keepalive ping: %v", err)
	}
	if string(payload) != "2" {
		t.Fatalf("expected keepalive ping payload '2', got %q", string(payload))
	}

	_ = bridgeBrowserClientConn.Close()
}

func TestBridgeProxmoxTerminalSkipsNilTranslatedPayloads(t *testing.T) {
	bridgeBrowserServerConn, bridgeBrowserClientConn, bridgeBrowserCleanup := testutil.NewWebSocketPair(t)
	defer bridgeBrowserCleanup()
	bridgeUpstreamServerConn, bridgeUpstreamClientConn, bridgeUpstreamCleanup := testutil.NewWebSocketPair(t)
	defer bridgeUpstreamCleanup()

	go proxmoxpkg.BridgeProxmoxTerminal(bridgeBrowserServerConn, bridgeUpstreamServerConn)

	if err := bridgeBrowserClientConn.WriteMessage(websocket.TextMessage, []byte(`{"type":"unknown"}`)); err != nil {
		t.Fatalf("failed to write unknown control message: %v", err)
	}
	// Follow with a ping so ordering proves the unknown frame was skipped without sleeping.
	if err := bridgeBrowserClientConn.WriteMessage(websocket.TextMessage, []byte(`{"type":"ping"}`)); err != nil {
		t.Fatalf("failed to write ping control message: %v", err)
	}

	_ = bridgeUpstreamClientConn.SetReadDeadline(time.Now().Add(2 * time.Second))
	_, payload, err := bridgeUpstreamClientConn.ReadMessage()
	if err != nil {
		t.Fatalf("failed to read follow-up ping payload: %v", err)
	}
	if string(payload) != "2" {
		t.Fatalf("expected unknown control message to be skipped before ping '2', got %q", string(payload))
	}
}

func TestBridgeProxmoxTerminalAdditionalLifecycleBranches(t *testing.T) {
	t.Run("ignore non terminal message types and handle upstream write failure", func(t *testing.T) {
		bridgeBrowserServerConn, bridgeBrowserClientConn, bridgeBrowserCleanup := testutil.NewWebSocketPair(t)
		defer bridgeBrowserCleanup()
		bridgeUpstreamServerConn, bridgeUpstreamClientConn, bridgeUpstreamCleanup := testutil.NewWebSocketPair(t)
		defer bridgeUpstreamCleanup()

		go proxmoxpkg.BridgeProxmoxTerminal(bridgeBrowserServerConn, bridgeUpstreamServerConn)

		if err := bridgeBrowserClientConn.WriteMessage(websocket.PingMessage, []byte("keepalive")); err != nil {
			t.Fatalf("failed to write browser ping message: %v", err)
		}

		_ = bridgeUpstreamClientConn.Close()
		if err := bridgeBrowserClientConn.WriteMessage(websocket.TextMessage, []byte(`{"type":"input","data":"ls\n"}`)); err != nil {
			t.Fatalf("failed to write browser input message: %v", err)
		}
	})

	t.Run("upstream close triggers done branch", func(t *testing.T) {
		bridgeBrowserServerConn, bridgeBrowserClientConn, bridgeBrowserCleanup := testutil.NewWebSocketPair(t)
		defer bridgeBrowserCleanup()
		bridgeUpstreamServerConn, bridgeUpstreamClientConn, bridgeUpstreamCleanup := testutil.NewWebSocketPair(t)
		defer bridgeUpstreamCleanup()

		bridgeDone := make(chan struct{})
		go func() {
			defer close(bridgeDone)
			proxmoxpkg.BridgeProxmoxTerminal(bridgeBrowserServerConn, bridgeUpstreamServerConn)
		}()

		if err := bridgeBrowserClientConn.WriteMessage(websocket.TextMessage, []byte(`{"type":"input","data":"pwd\n"}`)); err != nil {
			t.Fatalf("failed to write browser input message: %v", err)
		}
		_ = bridgeUpstreamClientConn.Close()

		select {
		case <-bridgeDone:
		case <-time.After(2 * time.Second):
			t.Fatal("timed out waiting for bridge to exit after upstream close")
		}
	})

	t.Run("browser write failure while forwarding upstream output", func(t *testing.T) {
		bridgeBrowserServerConn, bridgeBrowserClientConn, bridgeBrowserCleanup := testutil.NewWebSocketPair(t)
		defer bridgeBrowserCleanup()
		bridgeUpstreamServerConn, bridgeUpstreamClientConn, bridgeUpstreamCleanup := testutil.NewWebSocketPair(t)
		defer bridgeUpstreamCleanup()

		go proxmoxpkg.BridgeProxmoxTerminal(bridgeBrowserServerConn, bridgeUpstreamServerConn)
		_ = bridgeBrowserClientConn.Close()

		if err := bridgeUpstreamClientConn.WriteMessage(websocket.BinaryMessage, []byte("upstream-payload")); err != nil {
			t.Fatalf("failed to write upstream payload: %v", err)
		}
	})
}

func TestBridgeProxmoxTerminalDeterministicRemainingBranches(t *testing.T) {
	t.Run("upstream to browser write failure", func(t *testing.T) {
		browserServerConn, _, browserCleanup := testutil.NewWebSocketPair(t)
		defer browserCleanup()
		upstreamServerConn, _, upstreamCleanup := testutil.NewWebSocketPair(t)
		defer upstreamCleanup()

		originalWrite := proxmoxpkg.ProxmoxWSWriteMessage
		originalRead := proxmoxpkg.ProxmoxWSReadMessage
		writeFailed := make(chan struct{})
		var writeFailedOnce sync.Once
		upstreamReads := 0
		withProxmoxStreamHooks(
			t,
			func(conn *websocket.Conn, messageType int, payload []byte) error {
				if conn == browserServerConn {
					writeFailedOnce.Do(func() { close(writeFailed) })
					return errors.New("forced browser write failure")
				}
				return originalWrite(conn, messageType, payload)
			},
			func(conn *websocket.Conn) (int, []byte, error) {
				if conn == upstreamServerConn {
					if upstreamReads == 0 {
						upstreamReads++
						return websocket.BinaryMessage, []byte("from-upstream"), nil
					}
					return 0, nil, io.EOF
				}
				if conn == browserServerConn {
					<-writeFailed
					return 0, nil, io.EOF
				}
				return originalRead(conn)
			},
			nil,
			nil,
		)

		proxmoxpkg.BridgeProxmoxTerminal(browserServerConn, upstreamServerConn)
	})

	t.Run("keepalive write failure", func(t *testing.T) {
		browserServerConn, _, browserCleanup := testutil.NewWebSocketPair(t)
		defer browserCleanup()
		upstreamServerConn, _, upstreamCleanup := testutil.NewWebSocketPair(t)
		defer upstreamCleanup()

		setProxmoxTerminalKeepaliveIntervalForTest(t, time.Millisecond)

		originalWrite := proxmoxpkg.ProxmoxWSWriteMessage
		originalRead := proxmoxpkg.ProxmoxWSReadMessage
		keepaliveFailed := make(chan struct{})
		var keepaliveFailedOnce sync.Once
		withProxmoxStreamHooks(
			t,
			func(conn *websocket.Conn, messageType int, payload []byte) error {
				if conn == upstreamServerConn && messageType == websocket.BinaryMessage && string(payload) == "2" {
					keepaliveFailedOnce.Do(func() { close(keepaliveFailed) })
					return errors.New("forced keepalive write failure")
				}
				return originalWrite(conn, messageType, payload)
			},
			func(conn *websocket.Conn) (int, []byte, error) {
				if conn == upstreamServerConn {
					<-keepaliveFailed
					return 0, nil, io.EOF
				}
				if conn == browserServerConn {
					<-keepaliveFailed
					return 0, nil, io.EOF
				}
				return originalRead(conn)
			},
			nil,
			nil,
		)

		proxmoxpkg.BridgeProxmoxTerminal(browserServerConn, upstreamServerConn)
	})

	t.Run("ignore non data frame", func(t *testing.T) {
		browserServerConn, _, browserCleanup := testutil.NewWebSocketPair(t)
		defer browserCleanup()
		upstreamServerConn, _, upstreamCleanup := testutil.NewWebSocketPair(t)
		defer upstreamCleanup()

		originalRead := proxmoxpkg.ProxmoxWSReadMessage
		browserDone := make(chan struct{})
		browserReads := 0
		withProxmoxStreamHooks(
			t,
			nil,
			func(conn *websocket.Conn) (int, []byte, error) {
				if conn == upstreamServerConn {
					<-browserDone
					return 0, nil, io.EOF
				}
				if conn == browserServerConn {
					browserReads++
					if browserReads == 1 {
						return websocket.PingMessage, []byte("ignored"), nil
					}
					close(browserDone)
					return 0, nil, io.EOF
				}
				return originalRead(conn)
			},
			nil,
			nil,
		)

		proxmoxpkg.BridgeProxmoxTerminal(browserServerConn, upstreamServerConn)
	})

	t.Run("browser input write to proxmox failure", func(t *testing.T) {
		browserServerConn, _, browserCleanup := testutil.NewWebSocketPair(t)
		defer browserCleanup()
		upstreamServerConn, _, upstreamCleanup := testutil.NewWebSocketPair(t)
		defer upstreamCleanup()

		originalWrite := proxmoxpkg.ProxmoxWSWriteMessage
		originalRead := proxmoxpkg.ProxmoxWSReadMessage
		writeFailed := make(chan struct{})
		var writeFailedOnce sync.Once
		browserReads := 0
		withProxmoxStreamHooks(
			t,
			func(conn *websocket.Conn, messageType int, payload []byte) error {
				if conn == upstreamServerConn && messageType == websocket.BinaryMessage {
					writeFailedOnce.Do(func() { close(writeFailed) })
					return errors.New("forced proxmox write failure")
				}
				return originalWrite(conn, messageType, payload)
			},
			func(conn *websocket.Conn) (int, []byte, error) {
				if conn == upstreamServerConn {
					<-writeFailed
					return 0, nil, io.EOF
				}
				if conn == browserServerConn {
					browserReads++
					if browserReads == 1 {
						return websocket.TextMessage, []byte("ls\n"), nil
					}
					return 0, nil, io.EOF
				}
				return originalRead(conn)
			},
			nil,
			nil,
		)

		proxmoxpkg.BridgeProxmoxTerminal(browserServerConn, upstreamServerConn)
	})
}
