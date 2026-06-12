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
	"github.com/rclone/rclone/vfs"
	"github.com/rclone/rclone/vfs/vfscommon"
)

const bridgeVersion = "0.1.0"
const defaultStreamVFSCacheMaxSize = "64G"
const defaultStreamVFSCacheMaxAge = "24h"
const streamSeekCancelDistance int64 = 128 * int64(fs.Mebi)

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

type listTaskStartResponse struct {
	TaskID string `json:"task_id"`
}

type listTaskProgressResponse struct {
	TaskID     string `json:"task_id"`
	Status     string `json:"status"`
	Phase      string `json:"phase"`
	RemotePath string `json:"remote_path"`
	Discovered int    `json:"discovered"`
	Matched    int    `json:"matched"`
	Truncated  bool   `json:"truncated"`
	Error      string `json:"error,omitempty"`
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

type transferStatsResponse struct {
	Active     bool    `json:"active"`
	RemotePath string  `json:"remotePath"`
	Bytes      int64   `json:"bytes"`
	SpeedBps   float64 `json:"speedBps"`
	AverageBps float64 `json:"averageBps"`
	UpdatedAt  string  `json:"updatedAt"`
}

type streamServer struct {
	configPath   string
	remotePath   string
	cacheDir     string
	cacheMaxSize string
	cacheMaxAge  string
	baseURL      string
	server       *http.Server
	vfsys        *vfs.VFS

	streamMu      sync.Mutex
	nextStreamID  uint64
	activeStreams map[uint64]*activeStream
}

type transferStatsState struct {
	sync.Mutex
	active      int
	remotePath  string
	startedAt   time.Time
	updatedAt   time.Time
	bytes       int64
	windowBytes int64
	windowStart time.Time
	speedBps    float64
}

type trackedReadCloser struct {
	io.ReadCloser
}

type vfsReadCloser struct {
	stream *activeStream
}

type activeStream struct {
	id     uint64
	remote string
	start  int64
	handle vfs.Handle
	once   sync.Once
}

type listTask struct {
	id         string
	remotePath string
	cancel     context.CancelFunc
	done       chan struct{}

	mu         sync.Mutex
	status     string
	phase      string
	discovered int
	matched    int
	truncated  bool
	result     *listResponse
	err        string
}

var errLimitReached = errors.New("list limit reached")
var serverState struct {
	sync.Mutex
	current *streamServer
}
var transferStats transferStatsState
var listTasks struct {
	sync.Mutex
	next    uint64
	current map[string]*listTask
}

// ProxyFromEnvironment caches env values; reset lets proxy changes apply without restart.
//
//go:linkname resetHTTPProxyConfig net/http.resetProxyConfig
func resetHTTPProxyConfig()

func init() {
	configfile.Install()
	listTasks.current = make(map[string]*listTask)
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
	result, err := listRemote(context.Background(), configValue, remoteValue, int(limit), nil)
	if err != nil {
		return jsonString(bridgeError{Error: err.Error()})
	}
	return jsonString(result)
}

//export MiraiRcloneStartListTaskJson
func MiraiRcloneStartListTaskJson(configPath *C.char, remotePath *C.char, limit C.int) *C.char {
	configValue := cString(configPath)
	remoteValue := strings.TrimSpace(cString(remotePath))
	if remoteValue == "" {
		return jsonString(bridgeError{Error: "remote path is required"})
	}

	ctx, cancel := context.WithCancel(context.Background())
	task := newListTask(remoteValue, cancel)
	registerListTask(task)

	go func() {
		defer close(task.done)
		result, err := listRemote(ctx, configValue, remoteValue, int(limit), task)
		task.mu.Lock()
		defer task.mu.Unlock()
		if err != nil {
			if errors.Is(err, context.Canceled) {
				task.status = "canceled"
				task.phase = "canceled"
			} else {
				task.status = "error"
				task.phase = "error"
				task.err = err.Error()
			}
			return
		}
		task.status = "done"
		task.phase = "done"
		task.result = &result
		task.discovered = result.Count
		task.matched = len(result.Items)
		task.truncated = result.Truncated
	}()

	return jsonString(listTaskStartResponse{TaskID: task.id})
}

//export MiraiRcloneListTaskProgressJson
func MiraiRcloneListTaskProgressJson(taskID *C.char) *C.char {
	task, ok := findListTask(cString(taskID))
	if !ok {
		return jsonString(bridgeError{Error: "list task was not found"})
	}
	return jsonString(task.progress())
}

//export MiraiRcloneListTaskResultJson
func MiraiRcloneListTaskResultJson(taskID *C.char) *C.char {
	id := cString(taskID)
	task, ok := findListTask(id)
	if !ok {
		return jsonString(bridgeError{Error: "list task was not found"})
	}
	select {
	case <-task.done:
	default:
		return jsonString(bridgeError{Error: "list task is still running"})
	}

	task.mu.Lock()
	defer task.mu.Unlock()
	if task.err != "" {
		unregisterListTask(id)
		return jsonString(bridgeError{Error: task.err})
	}
	if task.status == "canceled" {
		unregisterListTask(id)
		return jsonString(bridgeError{Error: "list task was canceled"})
	}
	if task.result == nil {
		unregisterListTask(id)
		return jsonString(bridgeError{Error: "list task did not produce a result"})
	}
	result := *task.result
	unregisterListTask(id)
	return jsonString(result)
}

//export MiraiRcloneCancelListTaskJson
func MiraiRcloneCancelListTaskJson(taskID *C.char) *C.char {
	task, ok := findListTask(cString(taskID))
	if !ok {
		return jsonString(bridgeError{Error: "list task was not found"})
	}
	task.cancel()
	task.mu.Lock()
	if task.status == "running" {
		task.status = "canceling"
		task.phase = "canceling"
	}
	task.mu.Unlock()
	return jsonString(task.progress())
}

func listRemote(
	ctx context.Context,
	configValue string,
	remoteValue string,
	limit int,
	task *listTask,
) (listResponse, error) {
	remoteValue = strings.TrimSpace(remoteValue)
	if remoteValue == "" {
		return listResponse{}, errors.New("remote path is required")
	}
	if err := setConfigPath(configValue); err != nil {
		return listResponse{}, err
	}

	fsys, err := fs.NewFs(ctx, remoteValue)
	if err != nil {
		return listResponse{}, err
	}

	maxItems := limit
	if maxItems <= 0 || maxItems > 10000 {
		maxItems = 10000
	}

	result := listResponse{
		RemotePath: remoteValue,
		Items:      make([]listItem, 0, min(maxItems, 256)),
	}
	err = walk.ListR(ctx, fsys, "", true, -1, walk.ListObjects, func(entries fs.DirEntries) error {
		if err := ctx.Err(); err != nil {
			return err
		}
		entries.ForObject(func(object fs.Object) {
			if len(result.Items) >= maxItems {
				result.Truncated = true
				return
			}
			if task != nil {
				task.recordObject(result.Truncated)
			}
			result.Items = append(result.Items, listItem{
				Remote:  object.Remote(),
				Size:    object.Size(),
				ModTime: object.ModTime(ctx).UTC().Format(time.RFC3339Nano),
			})
			if task != nil {
				task.recordMatch(len(result.Items), result.Truncated)
			}
		})
		if len(result.Items) >= maxItems {
			result.Truncated = true
			if task != nil {
				task.recordTruncated()
			}
			return errLimitReached
		}
		return nil
	})
	if err != nil && !errors.Is(err, errLimitReached) {
		return listResponse{}, err
	}
	result.Count = len(result.Items)
	return result, nil
}

func newListTask(remotePath string, cancel context.CancelFunc) *listTask {
	return &listTask{
		remotePath: remotePath,
		cancel:     cancel,
		done:       make(chan struct{}),
		status:     "running",
		phase:      "listing",
	}
}

func registerListTask(task *listTask) {
	listTasks.Lock()
	defer listTasks.Unlock()
	listTasks.next++
	task.id = fmt.Sprintf("list-%d-%d", time.Now().UnixNano(), listTasks.next)
	listTasks.current[task.id] = task
}

func findListTask(id string) (*listTask, bool) {
	listTasks.Lock()
	defer listTasks.Unlock()
	task, ok := listTasks.current[id]
	return task, ok
}

func unregisterListTask(id string) {
	listTasks.Lock()
	defer listTasks.Unlock()
	delete(listTasks.current, id)
}

func cancelAllListTasks() {
	listTasks.Lock()
	tasks := make([]*listTask, 0, len(listTasks.current))
	for _, task := range listTasks.current {
		tasks = append(tasks, task)
	}
	listTasks.Unlock()

	for _, task := range tasks {
		task.cancel()
		task.mu.Lock()
		if task.status == "running" {
			task.status = "canceling"
			task.phase = "canceling"
		}
		task.mu.Unlock()
	}
}

func (task *listTask) recordObject(truncated bool) {
	task.mu.Lock()
	defer task.mu.Unlock()
	task.discovered++
	task.truncated = truncated
}

func (task *listTask) recordMatch(count int, truncated bool) {
	task.mu.Lock()
	defer task.mu.Unlock()
	task.matched = count
	task.truncated = truncated
}

func (task *listTask) recordTruncated() {
	task.mu.Lock()
	defer task.mu.Unlock()
	task.truncated = true
}

func (task *listTask) progress() listTaskProgressResponse {
	task.mu.Lock()
	defer task.mu.Unlock()
	return listTaskProgressResponse{
		TaskID:     task.id,
		Status:     task.status,
		Phase:      task.phase,
		RemotePath: task.remotePath,
		Discovered: task.discovered,
		Matched:    task.matched,
		Truncated:  task.truncated,
		Error:      task.err,
	}
}

//export MiraiRcloneStartStreamServerJson
func MiraiRcloneStartStreamServerJson(configPath *C.char, remotePath *C.char, cacheDir *C.char, cacheMaxSize *C.char, cacheMaxAge *C.char) *C.char {
	configValue := cString(configPath)
	remoteValue := strings.TrimSpace(cString(remotePath))
	cacheDirValue := trimPathQuotes(cString(cacheDir))
	cacheMaxSizeValue := strings.TrimSpace(cString(cacheMaxSize))
	cacheMaxAgeValue := strings.TrimSpace(cString(cacheMaxAge))
	if remoteValue == "" {
		return jsonString(bridgeError{Error: "remote path is required"})
	}
	if err := setConfigPath(configValue); err != nil {
		return jsonString(bridgeError{Error: err.Error()})
	}
	if err := setCacheDir(cacheDirValue); err != nil {
		return jsonString(bridgeError{Error: err.Error()})
	}
	configKey := config.GetConfigPath()
	cacheKey := config.GetCacheDir()
	serverState.Lock()
	if serverState.current != nil &&
		serverState.current.configPath == configKey &&
		serverState.current.remotePath == remoteValue &&
		serverState.current.cacheDir == cacheKey &&
		serverState.current.cacheMaxSize == cacheMaxSizeValue &&
		serverState.current.cacheMaxAge == cacheMaxAgeValue {
		baseURL := serverState.current.baseURL
		serverState.Unlock()
		return jsonString(streamResponse{
			BaseURL:    baseURL,
			ConfigPath: configKey,
			RemotePath: remoteValue,
		})
	}
	serverState.Unlock()

	ctx := context.Background()
	fsys, err := fs.NewFs(ctx, remoteValue)
	if err != nil {
		return jsonString(bridgeError{Error: err.Error()})
	}
	vfsOpt, err := streamVFSOptions(cacheMaxSizeValue, cacheMaxAgeValue)
	if err != nil {
		return jsonString(bridgeError{Error: err.Error()})
	}
	vfsys := vfs.New(fsys, &vfsOpt)

	listener, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		return jsonString(bridgeError{Error: err.Error()})
	}
	baseURL := "http://" + listener.Addr().String()
	current := &streamServer{
		configPath:   configKey,
		remotePath:   remoteValue,
		cacheDir:     cacheKey,
		cacheMaxSize: cacheMaxSizeValue,
		cacheMaxAge:  cacheMaxAgeValue,
		baseURL:      baseURL,
		vfsys:        vfsys,
	}
	mux := http.NewServeMux()
	mux.HandleFunc("/stream", func(w http.ResponseWriter, r *http.Request) {
		serveObject(current, w, r)
	})
	server := &http.Server{Handler: mux}
	current.server = server
	serverState.Lock()
	if serverState.current != nil {
		serverState.current.close()
	}
	serverState.current = current
	serverState.Unlock()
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
	cancelAllListTasks()

	serverState.Lock()
	if serverState.current != nil {
		serverState.current.close()
		serverState.current = nil
	}
	serverState.Unlock()

	resetHTTPProxyConfig()
	fshttp.ResetTransport()
	transferStats.reset()
	return jsonString(map[string]string{"status": "reset"})
}

//export MiraiRcloneTransferStatsJson
func MiraiRcloneTransferStatsJson() *C.char {
	return jsonString(transferStats.snapshot())
}

//export MiraiRcloneBridgeFreeString
func MiraiRcloneBridgeFreeString(value *C.char) {
	C.free(unsafe.Pointer(value))
}

func serveObject(server *streamServer, w http.ResponseWriter, r *http.Request) {
	remote := strings.TrimPrefix(r.URL.Query().Get("path"), "/")
	if remote == "" {
		http.Error(w, "path is required", http.StatusBadRequest)
		return
	}
	handle, err := server.vfsys.Open(remote)
	if err != nil {
		http.Error(w, err.Error(), http.StatusNotFound)
		return
	}
	closeHandle := true
	defer func() {
		if closeHandle {
			_ = handle.Close()
		}
	}()
	info, err := handle.Stat()
	if err != nil {
		http.Error(w, err.Error(), http.StatusNotFound)
		return
	}

	size := info.Size()
	rangeHeader := r.Header.Get("Range")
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
		status = http.StatusPartialContent
	}
	if start > 0 {
		if _, err := handle.Seek(start, io.SeekStart); err != nil {
			http.Error(w, err.Error(), http.StatusRequestedRangeNotSatisfiable)
			return
		}
	}

	contentLength := size
	if status == http.StatusPartialContent {
		contentLength = end - start + 1
		w.Header().Set("Content-Range", fmt.Sprintf("bytes %d-%d/%d", start, end, size))
	}
	w.Header().Set("Accept-Ranges", "bytes")
	w.Header().Set("Content-Length", fmt.Sprintf("%d", contentLength))
	w.Header().Set("Content-Type", contentType(remote))
	if r.Method == http.MethodHead {
		w.WriteHeader(status)
		return
	}

	stream := server.registerStream(remote, start, handle)
	closeHandle = false
	transferStats.begin(remote)
	reader := trackedReadCloser{ReadCloser: vfsReadCloser{stream: stream}}
	defer func() {
		_ = reader.Close()
		server.unregisterStream(stream)
	}()

	w.WriteHeader(status)
	if status == http.StatusPartialContent {
		_, _ = io.CopyN(w, reader, contentLength)
	} else {
		_, _ = io.Copy(w, reader)
	}
}

func (reader vfsReadCloser) Close() error {
	if reader.stream == nil {
		return nil
	}
	return reader.stream.close()
}

func (reader vfsReadCloser) Read(buffer []byte) (int, error) {
	if reader.stream == nil {
		return 0, io.ErrClosedPipe
	}
	return reader.stream.handle.Read(buffer)
}

func (reader trackedReadCloser) Read(buffer []byte) (int, error) {
	n, err := reader.ReadCloser.Read(buffer)
	transferStats.add(n)
	return n, err
}

func (reader trackedReadCloser) Close() error {
	transferStats.end()
	return reader.ReadCloser.Close()
}

func (server *streamServer) registerStream(remote string, start int64, handle vfs.Handle) *activeStream {
	server.streamMu.Lock()
	server.nextStreamID++
	stream := &activeStream{
		id:     server.nextStreamID,
		remote: remote,
		start:  start,
		handle: handle,
	}
	if server.activeStreams == nil {
		server.activeStreams = map[uint64]*activeStream{}
	}
	var staleStreams []*activeStream
	for id, active := range server.activeStreams {
		if active.remote == remote && abs64(active.start-start) > streamSeekCancelDistance {
			staleStreams = append(staleStreams, active)
			delete(server.activeStreams, id)
		}
	}
	server.activeStreams[stream.id] = stream
	server.streamMu.Unlock()

	for _, stale := range staleStreams {
		_ = stale.close()
	}
	return stream
}

func (server *streamServer) unregisterStream(stream *activeStream) {
	if stream == nil {
		return
	}
	server.streamMu.Lock()
	if active, ok := server.activeStreams[stream.id]; ok && active == stream {
		delete(server.activeStreams, stream.id)
	}
	server.streamMu.Unlock()
}

func (server *streamServer) closeActiveStreams() {
	server.streamMu.Lock()
	streams := make([]*activeStream, 0, len(server.activeStreams))
	for id, stream := range server.activeStreams {
		streams = append(streams, stream)
		delete(server.activeStreams, id)
	}
	server.streamMu.Unlock()

	for _, stream := range streams {
		_ = stream.close()
	}
}

func (stream *activeStream) close() error {
	if stream == nil || stream.handle == nil {
		return nil
	}
	var err error
	stream.once.Do(func() {
		err = stream.handle.Close()
	})
	return err
}

func (server *streamServer) close() {
	server.closeActiveStreams()
	if server.server != nil {
		_ = server.server.Close()
	}
	if server.vfsys != nil {
		server.vfsys.Shutdown()
		server.vfsys = nil
	}
}

func abs64(value int64) int64 {
	if value < 0 {
		return -value
	}
	return value
}

func (stats *transferStatsState) begin(remote string) {
	now := time.Now()
	stats.Lock()
	if stats.active == 0 {
		stats.startedAt = now
		stats.bytes = 0
		stats.windowBytes = 0
		stats.windowStart = now
		stats.speedBps = 0
	}
	stats.active++
	stats.remotePath = remote
	stats.updatedAt = now
	stats.Unlock()
}

func (stats *transferStatsState) add(bytes int) {
	if bytes <= 0 {
		return
	}
	now := time.Now()
	stats.Lock()
	if stats.windowStart.IsZero() {
		stats.windowStart = now
	}
	stats.bytes += int64(bytes)
	stats.windowBytes += int64(bytes)
	stats.updatedAt = now
	if elapsed := now.Sub(stats.windowStart); elapsed >= time.Second {
		stats.speedBps = float64(stats.windowBytes) / elapsed.Seconds()
		stats.windowBytes = 0
		stats.windowStart = now
	}
	stats.Unlock()
}

func (stats *transferStatsState) end() {
	stats.Lock()
	if stats.active > 0 {
		stats.active--
	}
	if stats.active == 0 {
		stats.speedBps = 0
		stats.windowBytes = 0
		stats.windowStart = time.Now()
	}
	stats.Unlock()
}

func (stats *transferStatsState) reset() {
	stats.Lock()
	stats.active = 0
	stats.remotePath = ""
	stats.startedAt = time.Time{}
	stats.updatedAt = time.Time{}
	stats.bytes = 0
	stats.windowBytes = 0
	stats.windowStart = time.Time{}
	stats.speedBps = 0
	stats.Unlock()
}

func (stats *transferStatsState) snapshot() transferStatsResponse {
	now := time.Now()
	stats.Lock()
	defer stats.Unlock()

	speed := stats.speedBps
	if stats.active > 0 {
		if elapsed := now.Sub(stats.windowStart); stats.windowBytes > 0 && elapsed > 0 {
			speed = float64(stats.windowBytes) / elapsed.Seconds()
		}
		if now.Sub(stats.updatedAt) > 2*time.Second {
			speed = 0
		}
	} else {
		speed = 0
	}

	average := 0.0
	if !stats.startedAt.IsZero() {
		if elapsed := now.Sub(stats.startedAt); elapsed > 0 {
			average = float64(stats.bytes) / elapsed.Seconds()
		}
	}

	updatedAt := ""
	if !stats.updatedAt.IsZero() {
		updatedAt = stats.updatedAt.UTC().Format(time.RFC3339Nano)
	}
	return transferStatsResponse{
		Active:     stats.active > 0,
		RemotePath: stats.remotePath,
		Bytes:      stats.bytes,
		SpeedBps:   speed,
		AverageBps: average,
		UpdatedAt:  updatedAt,
	}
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

func streamVFSOptions(cacheMaxSizeValue string, cacheMaxAgeValue string) (vfscommon.Options, error) {
	opt := vfscommon.Opt
	opt.ReadOnly = true
	opt.CacheMode = vfscommon.CacheModeFull
	opt.ReadAhead = 128 * fs.Mebi

	if cacheMaxSizeValue == "" {
		cacheMaxSizeValue = defaultStreamVFSCacheMaxSize
	}
	if err := opt.CacheMaxSize.Set(cacheMaxSizeValue); err != nil {
		return opt, fmt.Errorf("invalid VFS cache max size %q: %w", cacheMaxSizeValue, err)
	}

	if cacheMaxAgeValue == "" {
		cacheMaxAgeValue = defaultStreamVFSCacheMaxAge
	}
	if err := opt.CacheMaxAge.Set(cacheMaxAgeValue); err != nil {
		return opt, fmt.Errorf("invalid VFS cache max age %q: %w", cacheMaxAgeValue, err)
	}

	return opt, nil
}

func setConfigPath(value string) error {
	value = trimPathQuotes(value)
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

func setCacheDir(value string) error {
	value = trimPathQuotes(value)
	if value == "" {
		return nil
	}
	abs, err := filepath.Abs(value)
	if err != nil {
		return err
	}
	if err := os.MkdirAll(abs, 0700); err != nil {
		return err
	}
	return config.SetCacheDir(abs)
}

func trimPathQuotes(value string) string {
	value = strings.TrimSpace(value)
	if len(value) >= 2 {
		first := value[0]
		last := value[len(value)-1]
		if (first == '"' && last == '"') || (first == '\'' && last == '\'') {
			return strings.TrimSpace(value[1 : len(value)-1])
		}
	}
	return value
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
