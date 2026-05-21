package main

/*
#include <stdlib.h>
*/
import "C"

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"sync"
	"time"
	"unsafe"

	_ "github.com/rclone/rclone/backend/drive"
	_ "github.com/rclone/rclone/backend/local"
	"github.com/rclone/rclone/fs"
	"github.com/rclone/rclone/fs/config"
	"github.com/rclone/rclone/fs/config/configfile"
	"github.com/rclone/rclone/fs/fshttp"
	"github.com/rclone/rclone/fs/walk"
)

const bridgeVersion = "0.1.0"

type bridgeStatus struct {
	BridgeVersion string `json:"bridge_version"`
	RcloneVersion string `json:"rclone_version"`
	GoVersion     string `json:"go_version"`
	GoOS          string `json:"go_os"`
	GoArch        string `json:"go_arch"`
}

type bridgeError struct {
	Error string `json:"error"`
}

type listResponse struct {
	RemotePath string     `json:"remote_path"`
	Count      int        `json:"count"`
	Truncated  bool       `json:"truncated"`
	Items      []listItem `json:"items"`
}

type listItem struct {
	Remote  string `json:"remote"`
	Size    int64  `json:"size"`
	ModTime string `json:"mod_time"`
}

type streamResponse struct {
	BaseURL    string `json:"base_url"`
	ConfigPath string `json:"config_path"`
	RemotePath string `json:"remote_path"`
}

type streamServer struct {
	configPath string
	remotePath string
	baseURL    string
	server     *http.Server
}

var errLimitReached = errors.New("list limit reached")
var serverState struct {
	sync.Mutex
	current *streamServer
}

// ProxyFromEnvironment caches env values; reset lets proxy changes apply without restart.
//
//go:linkname resetHTTPProxyConfig net/http.resetProxyConfig
func resetHTTPProxyConfig()

func init() {
	configfile.Install()
}

//export MiraiRcloneBridgeStatus
func MiraiRcloneBridgeStatus() *C.char {
	payload, err := json.Marshal(bridgeStatus{
		BridgeVersion: bridgeVersion,
		RcloneVersion: fs.Version,
		GoVersion:     runtime.Version(),
		GoOS:          runtime.GOOS,
		GoArch:        runtime.GOARCH,
	})
	if err != nil {
		return C.CString(`{"error":"failed to marshal bridge status"}`)
	}
	return C.CString(string(payload))
}

//export MiraiRcloneListJson
func MiraiRcloneListJson(configPath *C.char, remotePath *C.char, limit C.int) *C.char {
	configValue := cString(configPath)
	remoteValue := strings.TrimSpace(cString(remotePath))
	if remoteValue == "" {
		return jsonString(bridgeError{Error: "remote path is required"})
	}
	if err := setConfigPath(configValue); err != nil {
		return jsonString(bridgeError{Error: err.Error()})
	}

	ctx := context.Background()
	fsys, err := fs.NewFs(ctx, remoteValue)
	if err != nil {
		return jsonString(bridgeError{Error: err.Error()})
	}

	maxItems := int(limit)
	if maxItems <= 0 || maxItems > 10000 {
		maxItems = 10000
	}

	result := listResponse{
		RemotePath: remoteValue,
		Items:      make([]listItem, 0, min(maxItems, 256)),
	}
	err = walk.ListR(ctx, fsys, "", true, -1, walk.ListObjects, func(entries fs.DirEntries) error {
		entries.ForObject(func(object fs.Object) {
			if len(result.Items) >= maxItems {
				result.Truncated = true
				return
			}
			result.Items = append(result.Items, listItem{
				Remote:  object.Remote(),
				Size:    object.Size(),
				ModTime: object.ModTime(ctx).UTC().Format(time.RFC3339Nano),
			})
		})
		if len(result.Items) >= maxItems {
			result.Truncated = true
			return errLimitReached
		}
		return nil
	})
	if err != nil && !errors.Is(err, errLimitReached) {
		return jsonString(bridgeError{Error: err.Error()})
	}
	result.Count = len(result.Items)
	return jsonString(result)
}

//export MiraiRcloneStartStreamServerJson
func MiraiRcloneStartStreamServerJson(configPath *C.char, remotePath *C.char) *C.char {
	configValue := cString(configPath)
	remoteValue := strings.TrimSpace(cString(remotePath))
	if remoteValue == "" {
		return jsonString(bridgeError{Error: "remote path is required"})
	}
	if err := setConfigPath(configValue); err != nil {
		return jsonString(bridgeError{Error: err.Error()})
	}
	ctx := context.Background()
	fsys, err := fs.NewFs(ctx, remoteValue)
	if err != nil {
		return jsonString(bridgeError{Error: err.Error()})
	}

	configKey := config.GetConfigPath()
	serverState.Lock()
	defer serverState.Unlock()
	if serverState.current != nil &&
		serverState.current.configPath == configKey &&
		serverState.current.remotePath == remoteValue {
		return jsonString(streamResponse{
			BaseURL:    serverState.current.baseURL,
			ConfigPath: configKey,
			RemotePath: remoteValue,
		})
	}
	if serverState.current != nil {
		_ = serverState.current.server.Close()
		serverState.current = nil
	}

	listener, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		return jsonString(bridgeError{Error: err.Error()})
	}
	mux := http.NewServeMux()
	mux.HandleFunc("/stream", func(w http.ResponseWriter, r *http.Request) {
		serveObject(ctx, fsys, w, r)
	})
	server := &http.Server{Handler: mux}
	baseURL := "http://" + listener.Addr().String()
	current := &streamServer{
		configPath: configKey,
		remotePath: remoteValue,
		baseURL:    baseURL,
		server:     server,
	}
	serverState.current = current
	go func() {
		if err := server.Serve(listener); err != nil && !errors.Is(err, http.ErrServerClosed) {
			fs.Errorf(nil, "MiraiCinema stream server stopped: %v", err)
		}
	}()
	return jsonString(streamResponse{
		BaseURL:    baseURL,
		ConfigPath: configKey,
		RemotePath: remoteValue,
	})
}

//export MiraiRcloneResetJson
func MiraiRcloneResetJson() *C.char {
	serverState.Lock()
	if serverState.current != nil {
		_ = serverState.current.server.Close()
		serverState.current = nil
	}
	serverState.Unlock()

	resetHTTPProxyConfig()
	fshttp.ResetTransport()
	return jsonString(map[string]string{"status": "reset"})
}

//export MiraiRcloneBridgeFreeString
func MiraiRcloneBridgeFreeString(value *C.char) {
	C.free(unsafe.Pointer(value))
}

func serveObject(ctx context.Context, fsys fs.Fs, w http.ResponseWriter, r *http.Request) {
	remote := strings.TrimPrefix(r.URL.Query().Get("path"), "/")
	if remote == "" {
		http.Error(w, "path is required", http.StatusBadRequest)
		return
	}
	object, err := fsys.NewObject(ctx, remote)
	if err != nil {
		http.Error(w, err.Error(), http.StatusNotFound)
		return
	}

	size := object.Size()
	rangeHeader := r.Header.Get("Range")
	var options []fs.OpenOption
	status := http.StatusOK
	start := int64(0)
	end := size - 1
	if rangeHeader != "" {
		rangeOption, err := fs.ParseRangeOption(rangeHeader)
		if err != nil {
			http.Error(w, err.Error(), http.StatusRequestedRangeNotSatisfiable)
			return
		}
		offset, limit := rangeOption.Decode(size)
		start = offset
		if limit >= 0 {
			end = offset + limit - 1
		} else {
			end = size - 1
		}
		if end >= size {
			end = size - 1
		}
		if size <= 0 || start < 0 || end < start || start >= size {
			w.Header().Set("Content-Range", fmt.Sprintf("bytes */%d", size))
			http.Error(w, "range not satisfiable", http.StatusRequestedRangeNotSatisfiable)
			return
		}
		options = append(options, rangeOption)
		status = http.StatusPartialContent
	}

	reader, err := object.Open(ctx, options...)
	if err != nil {
		http.Error(w, err.Error(), http.StatusBadGateway)
		return
	}
	defer reader.Close()

	contentLength := size
	if status == http.StatusPartialContent {
		contentLength = end - start + 1
		w.Header().Set("Content-Range", fmt.Sprintf("bytes %d-%d/%d", start, end, size))
	}
	w.Header().Set("Accept-Ranges", "bytes")
	w.Header().Set("Content-Length", fmt.Sprintf("%d", contentLength))
	w.Header().Set("Content-Type", contentType(remote))
	w.WriteHeader(status)
	if r.Method == http.MethodHead {
		return
	}
	_, _ = io.Copy(w, reader)
}

func contentType(remote string) string {
	lower := strings.ToLower(remote)
	switch {
	case strings.HasSuffix(lower, ".mkv"):
		return "video/x-matroska"
	case strings.HasSuffix(lower, ".mp4"), strings.HasSuffix(lower, ".m4v"):
		return "video/mp4"
	case strings.HasSuffix(lower, ".webm"):
		return "video/webm"
	case strings.HasSuffix(lower, ".avi"):
		return "video/x-msvideo"
	default:
		return "application/octet-stream"
	}
}

func setConfigPath(value string) error {
	value = strings.TrimSpace(value)
	if value == "" {
		return nil
	}
	info, err := os.Stat(value)
	if err == nil && info.IsDir() {
		value = filepath.Join(value, "rclone.conf")
	}
	if err := config.SetConfigPath(value); err != nil {
		return err
	}
	configfile.Install()
	return nil
}

func cString(value *C.char) string {
	if value == nil {
		return ""
	}
	return C.GoString(value)
}

func jsonString(value any) *C.char {
	payload, err := json.Marshal(value)
	if err != nil {
		return C.CString(`{"error":"failed to marshal bridge response"}`)
	}
	return C.CString(string(payload))
}

func main() {}
