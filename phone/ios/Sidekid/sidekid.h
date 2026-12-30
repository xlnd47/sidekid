// What phone/core offers. See phone/core/src/ffi.rs.
#ifndef SIDEKID_H
#define SIDEKID_H
#include <stdbool.h>
#include <stdint.h>

typedef struct Phone Phone;
typedef struct {
    bool on;
    uint64_t secs;
    bool child_speaks;
    bool mic_blocked;
} CallNow;

bool sidekid_code_is_right(const char *code);
Phone *sidekid_start(const char *code, const char *child, const char *language,
                     const char *road, const char *name, void *owner,
                     void (*news)(void *owner, const char *json));
void sidekid_stop(Phone *phone);
void sidekid_try_address(const Phone *phone, const char *address);
void sidekid_add_minutes(const Phone *phone, int32_t minutes);
void sidekid_answer(const Phone *phone, uint16_t minutes);
void sidekid_say(const Phone *phone, const char *words);
void sidekid_bell(const Phone *phone, const uint8_t *token, uintptr_t len, bool sandbox);
void sidekid_call(const Phone *phone, bool on);
void sidekid_mute(const Phone *phone, bool on);
CallNow sidekid_now(const Phone *phone);

#endif
