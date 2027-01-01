// Replay the Bevy mesh capture through desktop OpenGL on an offscreen surface.
// No window system, VSYNC, disk access or pixel readback in the timed region.
#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <GL/gl.h>
#include <GL/glext.h>
#else
#define GL_GLEXT_PROTOTYPES
#include <EGL/egl.h>
#include <GL/gl.h>
#endif
#include <algorithm>
#include <array>
#include <cstdint>
#include <cstdio>
#include <fstream>
#include <stdexcept>
#include <string>
#include <utility>
#include <vector>

constexpr int width = 1536, height = 576, warmup = 60, runs = 360;
using Buffer = std::vector<unsigned char>;
struct Mesh {
	Buffer vertices, indices;
};
using Frame = std::vector<Mesh>;

static void check(bool ok, const char* message) {
	if (!ok) throw std::runtime_error(message);
}

#ifdef _WIN32
// opengl32 exports 1.1. Resolve the remaining entry points on the active ICD.
static PFNGLGENQUERIESPROC glGenQueries;
static PFNGLBEGINQUERYPROC glBeginQuery;
static PFNGLENDQUERYPROC glEndQuery;
static PFNGLGETQUERYOBJECTUI64VPROC glGetQueryObjectui64v;
static PFNGLDELETEQUERIESPROC glDeleteQueries;
static PFNGLGETQUERYIVPROC glGetQueryiv;
static PFNGLGENBUFFERSPROC glGenBuffers;
static PFNGLBINDBUFFERPROC glBindBuffer;
static PFNGLBUFFERDATAPROC glBufferData;
static PFNGLDELETEBUFFERSPROC glDeleteBuffers;

template<typename T> static void load(T& function, const char* name) {
	function = reinterpret_cast<T>(wglGetProcAddress(name));
	check(function != nullptr, name);
}
#endif

static Buffer read_buffer(std::ifstream& input) {
	uint32_t bytes;
	input.read(reinterpret_cast<char*>(&bytes), sizeof(bytes));
	check(bytes <= 1024 * 1024, "unexpected buffer size in swing capture");
	Buffer data(bytes);
	if (bytes) input.read(reinterpret_cast<char*>(data.data()), bytes);
	return data;
}

static void replay(const char* file, const char* scene, int actors, int frames, bool check_swaps = false) {
	std::ifstream input(file, std::ios::binary);
	input.exceptions(std::ios::badbit | std::ios::failbit);
	std::vector<Frame> cycle(frames);
	std::printf("%s GPU x%d VBO+IBO B/frame:", scene, actors);
	for (auto& frame : cycle) {
		size_t bytes = 0;
		for (;;) {
			auto vertices = read_buffer(input);
			if (vertices.empty()) break;
			auto indices = read_buffer(input);
			check(vertices.size() % 40 == 0 && !indices.empty() && indices.size() % 12 == 0, "invalid packed Bevy mesh");
			bytes += vertices.size() + indices.size();
			frame.push_back({std::move(vertices), std::move(indices)});
		}
		check(!frame.empty(), "missing visible meshes");
		std::printf(" %zu", bytes);
	}
	std::puts("");

	std::vector<Buffer> previous(actors);
	GLuint queries[runs];
	glGenQueries(runs, queries);
	for (int i = 0; i < warmup + runs; ++i) {
		if (i >= warmup) glBeginQuery(GL_TIME_ELAPSED, queries[i - warmup]);
		glClear(GL_COLOR_BUFFER_BIT);
		for (const auto& mesh : cycle[i % frames]) {
			glBufferData(GL_ARRAY_BUFFER, mesh.vertices.size(), mesh.vertices.data(), GL_STREAM_DRAW);
			glBufferData(GL_ELEMENT_ARRAY_BUFFER, mesh.indices.size(), mesh.indices.data(), GL_STREAM_DRAW);
			glDrawElements(GL_TRIANGLES, mesh.indices.size() / sizeof(uint32_t), GL_UNSIGNED_INT, nullptr);
		}
		if (i >= warmup) glEndQuery(GL_TIME_ELAPSED);
		// Read each actor's own region during warmup. Consecutive run+swing
		// pairs hold the same pose while exchanging day and night artwork.
		if (i < frames) {
			for (int actor = 0; actor < actors; ++actor) {
				Buffer pixels(384 * height * 4);
				glReadPixels(actor * 960, 0, 384, height, GL_RGBA, GL_UNSIGNED_BYTE, pixels.data());
				check(glGetError() == GL_NO_ERROR && std::any_of(pixels.begin(), pixels.end(), [](auto b) { return b != 0; }), "empty actor region");
				if (check_swaps && i % 2) check(pixels != previous[actor], "skin swap did not reach the screen");
				previous[actor] = std::move(pixels);
			}
		}
	}
	std::array<GLuint64, runs> times;
	for (int i = 0; i < runs; ++i) glGetQueryObjectui64v(queries[i], GL_QUERY_RESULT, &times[i]);
	glDeleteQueries(runs, queries);
	check(glGetError() == GL_NO_ERROR, "OpenGL draw or timer query failed");
	std::sort(times.begin(), times.end());
	check(times[179] > 0, "no hardware timer results");
	std::printf("%s GPU x%d p50/p95 us: %.3f / %.3f\n", scene, actors, times[179] / 1000., times[341] / 1000.);
}

int main(int argc, char** argv) try {
	check(argc == 4, "expected mesh-1.bin, mesh-2.bin and run-swing.bin");
#ifdef _WIN32
	// A hidden popup has an undecorated client area the size of the capture.
	auto window = CreateWindowA("STATIC", "", WS_POPUP, 0, 0, width, height, nullptr, nullptr, GetModuleHandle(nullptr), nullptr);
	check(window, "hidden WGL window failed");
	auto dc = GetDC(window);
	PIXELFORMATDESCRIPTOR format{};
	format.nSize = sizeof(format);
	format.nVersion = 1;
	format.dwFlags = PFD_DRAW_TO_WINDOW | PFD_SUPPORT_OPENGL | PFD_DOUBLEBUFFER;
	format.iPixelType = PFD_TYPE_RGBA;
	format.cColorBits = 32;
	format.cAlphaBits = 8;
	check(SetPixelFormat(dc, ChoosePixelFormat(dc, &format), &format), "no WGL RGBA back buffer");
	auto context = wglCreateContext(dc);
	check(context && wglMakeCurrent(dc, context), "WGL context failed");
	load(glGenQueries, "glGenQueries");
	load(glBeginQuery, "glBeginQuery");
	load(glEndQuery, "glEndQuery");
	load(glGetQueryObjectui64v, "glGetQueryObjectui64v");
	load(glDeleteQueries, "glDeleteQueries");
	load(glGetQueryiv, "glGetQueryiv");
	load(glGenBuffers, "glGenBuffers");
	load(glBindBuffer, "glBindBuffer");
	load(glBufferData, "glBufferData");
	load(glDeleteBuffers, "glDeleteBuffers");
#else
	auto display = eglGetDisplay(EGL_DEFAULT_DISPLAY);
	check(eglInitialize(display, nullptr, nullptr) && eglBindAPI(EGL_OPENGL_API), "EGL desktop OpenGL required");
	EGLint attrs[] = {EGL_SURFACE_TYPE, EGL_PBUFFER_BIT, EGL_RENDERABLE_TYPE, EGL_OPENGL_BIT,
	                  EGL_RED_SIZE, 8, EGL_GREEN_SIZE, 8, EGL_BLUE_SIZE, 8, EGL_ALPHA_SIZE, 8, EGL_NONE};
	EGLConfig config;
	EGLint count;
	check(eglChooseConfig(display, attrs, &config, 1, &count) && count, "no RGBA pbuffer");
	EGLint size[] = {EGL_WIDTH, width, EGL_HEIGHT, height, EGL_NONE};
	auto surface = eglCreatePbufferSurface(display, config, size);
	auto context = eglCreateContext(display, config, EGL_NO_CONTEXT, nullptr);
	check(surface && context && eglMakeCurrent(display, surface, surface, context), "EGL context failed");
#endif
	std::string renderer(reinterpret_cast<const char*>(glGetString(GL_RENDERER)));
	std::printf("%s, %s\n", renderer.c_str(), glGetString(GL_VERSION));
	for (auto cpu : {"llvmpipe", "softpipe", "Software Rasterizer", "SwiftShader", "Microsoft Basic Render"}) {
		check(renderer.find(cpu) == std::string::npos, "hardware GPU required for timing");
	}
	GLint bits = 0;
	glGetQueryiv(GL_TIME_ELAPSED, GL_QUERY_COUNTER_BITS, &bits);
	check(bits > 0, "GL_TIME_ELAPSED unavailable");
	glViewport(0, 0, width, height);
	glOrtho(-20., 140., 30., -30., -1., 1.); // 9.6 px per design unit
	GLuint buffers[2];
	glGenBuffers(2, buffers);
	glBindBuffer(GL_ARRAY_BUFFER, buffers[0]);
	glBindBuffer(GL_ELEMENT_ARRAY_BUFFER, buffers[1]);
	glEnableClientState(GL_VERTEX_ARRAY);
	glEnableClientState(GL_COLOR_ARRAY);
	glVertexPointer(3, GL_FLOAT, 40, nullptr);
	glColorPointer(4, GL_FLOAT, 40, reinterpret_cast<void*>(24));
	replay(argv[1], "swing", 1, 5);
	replay(argv[2], "swing", 2, 5);
	replay(argv[3], "run+swing", 2, 6, true);
	glDeleteBuffers(2, buffers);
#ifdef _WIN32
	wglMakeCurrent(nullptr, nullptr);
	wglDeleteContext(context);
	ReleaseDC(window, dc);
	DestroyWindow(window);
#else
	eglMakeCurrent(display, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
	eglDestroyContext(display, context);
	eglDestroySurface(display, surface);
	eglTerminate(display);
#endif
} catch (const std::exception& error) {
	std::fprintf(stderr, "%s\n", error.what());
	return 1;
}
