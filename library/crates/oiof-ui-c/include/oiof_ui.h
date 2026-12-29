/* A program that lets itself be seen, heard and used through OIOF.
 *
 * The program publishes itself, waits on oiof_ui_ready() with the rest of
 * what it waits on, and takes what happens with oiof_ui_next(). When it has
 * something new to show it paints it between oiof_ui_begin() and
 * oiof_ui_end(). It never learns who looks, nor waits for them.
 *
 * All of it is called from one thread, but oiof_ui_sound(), which can be
 * called from another. Text is UTF-8.
 */
#ifndef OIOF_UI_H
#define OIOF_UI_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct oiof_ui oiof_ui;

enum {
	/* Someone looks, or the size changed: width, height, scale. */
	OIOF_UI_SHOW = 1,
	/* Nobody looks any more. */
	OIOF_UI_HIDE,
	/* action, button, x, y, right, down, modifiers. */
	OIOF_UI_POINTER,
	/* pressed, key, code, modifiers. What it writes comes in OIOF_UI_TEXT. */
	OIOF_UI_KEY,
	/* text; pasted, whether it is pasted and not typed. */
	OIOF_UI_TEXT,
	/* focused, whether the keyboard is of the program. When it is not, no
	 * button nor key is held any more. */
	OIOF_UI_FOCUS,
	/* oiof_ui_begin() gave nothing before, and now it can be tried again. */
	OIOF_UI_CAN_PAINT,
	/* listening, whether someone takes the sound: while they do, the program
	 * does not play it by itself. */
	OIOF_UI_LISTENING,
	/* Someone calls an operation of the program: number, operation, and
	 * arguments, a JSON object. To be answered with oiof_ui_answer() or
	 * oiof_ui_refuse(), now or later. */
	OIOF_UI_REQUEST,
	/* text and caret: what an input method is composing, in place of what it
	 * was before, and where the caret is in it, in characters. Without text,
	 * nothing is any more. What it writes in the end comes in
	 * OIOF_UI_TEXT. Only after oiof_ui_caret(). */
	OIOF_UI_COMPOSE
};

enum { OIOF_UI_MOVE, OIOF_UI_LEAVE, OIOF_UI_PRESS, OIOF_UI_RELEASE, OIOF_UI_WHEEL };
enum { OIOF_UI_NO_BUTTON, OIOF_UI_LEFT, OIOF_UI_MIDDLE, OIOF_UI_RIGHT, OIOF_UI_BACK, OIOF_UI_FORWARD };
enum { OIOF_UI_SHIFT = 1, OIOF_UI_CTRL = 2, OIOF_UI_ALT = 4, OIOF_UI_META = 8 };

/* What does not go with the kind of event is 0. The pointers are valid until
 * the next oiof_ui_next(). */
typedef struct oiof_ui_event {
	int kind;
	uint32_t width, height;
	double scale;
	int action, button;
	/* In pixels of the image; the wheel, in lines. */
	double x, y, right, down;
	uint32_t modifiers;
	bool pressed, pasted, focused, listening;
	/* W3C names: key "a" or "Enter", code "KeyA". */
	const char *key, *code, *text;
	uint32_t caret;
	uint64_t number;
	const char *operation, *arguments;
} oiof_ui_event;

/* Publishes the program with its OPCP manifest, in JSON: `id` at least, and
 * its operations if it has any. `rate` and `channels` are those of its sound,
 * or 0 if it gives none. NULL if it cannot, and why, on stderr. */
oiof_ui *oiof_ui_publish(const char *manifest, uint32_t rate, uint32_t channels);

/* A file descriptor to wait on: it can be read while there are events. Only
 * to wait: oiof_ui_next() reads it. */
int oiof_ui_ready(const oiof_ui *ui);

/* Takes the next event; false if there is none. `size` is `sizeof *event`, so
 * that a program goes on with a later library, which can have more fields. A
 * `kind` that is not known has to be ignored. */
bool oiof_ui_next(oiof_ui *ui, oiof_ui_event *event, size_t size);

/* Memory of width × height pixels 0x..RRGGBB, without space between rows, to
 * paint on, with what was painted there the last time; `whole` says that all
 * has to be painted. NULL if nobody looks, or if it is soon for another: then,
 * on OIOF_UI_CAN_PAINT. */
uint32_t *oiof_ui_begin(oiof_ui *ui, uint32_t width, uint32_t height, bool *whole);

/* Gives what was painted, with the rows that changed. The memory is not
 * touched after this. */
void oiof_ui_end(oiof_ui *ui, uint32_t top, uint32_t rows, double scale);

/* The CSS name of the shape of the pointer over it. */
void oiof_ui_cursor(oiof_ui *ui, const char *shape);

/* Where text is being written, in pixels of the image, so that the input
 * methods, such as those of Japanese and Chinese, are next to it. With a
 * `height` of 0, no text is being written, and they are not offered. */
void oiof_ui_caret(oiof_ui *ui, double x, double y, double width, double height);

/* Puts a text on the clipboard of the user. */
void oiof_ui_copy(oiof_ui *ui, const char *text);

/* Gives `count` samples of the sound, as they are made: the values of all the
 * channels at each instant, one after another. Does nothing if nobody
 * listens. From one thread, which can be that of the audio: it never waits,
 * takes no lock and asks for no memory. */
void oiof_ui_sound(const oiof_ui *ui, const float *values, size_t count);

/* Answers an operation with its result, a JSON object, or says why it was
 * not done. */
void oiof_ui_answer(oiof_ui *ui, uint64_t number, const char *result);
void oiof_ui_refuse(oiof_ui *ui, uint64_t number, const char *why);

/* Tells the viewers that the program ends, and frees all. */
void oiof_ui_close(oiof_ui *ui);

#ifdef __cplusplus
}
#endif

#endif
