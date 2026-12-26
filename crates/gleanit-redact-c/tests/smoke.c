/* cc tests/smoke.c -Iinclude -L<target> -lgleanit_redact_c && ./a.out */
#include "gleanit_redact.h"
#include <stdio.h>
#include <string.h>

int main(void) {
  char *answer = gleanit_redact_call(
      "{\"op\":\"redact\",\"texts\":[\"电话 13812345678\"]}");
  int ok = answer && strstr(answer, "⟦PHONE_1⟧") && strstr(answer, "\"table\"");
  puts(answer ? answer : "(null)");
  gleanit_redact_free(answer);
  gleanit_redact_free(gleanit_redact_call(0));
  return ok ? 0 : 1;
}
