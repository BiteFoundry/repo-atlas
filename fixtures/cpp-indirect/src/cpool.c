/* A pthread pool in C: a ring buffer, a mutex, a condition variable, and a {name, fn} task table. */
#include <pthread.h>
#include <string.h>

#include "ind/cpool.h"

typedef void (*task_fn)(void *);

typedef struct task {
  task_fn fn;
  void *arg;
} task_t;

#define RING 8

struct cpool {
  task_t ring[RING];
  int head;
  int count;
  int stop;
  pthread_mutex_t mu;
  pthread_cond_t ready;
  pthread_t thread;
};

static void task_add(void *arg) { *(int *)arg += 5; }

static void task_double(void *arg) { *(int *)arg *= 2; }

static const struct {
  const char *name;
  task_fn fn;
} kTasks[] = {
    {"add", task_add},
    {"double", task_double},
};

/* The pool thread: waits, takes one task off the ring, runs it. */
static void *cpool_main(void *p) {
  struct cpool *pool = (struct cpool *)p;
  for (;;) {
    pthread_mutex_lock(&pool->mu);
    while (pool->count == 0 && !pool->stop) {
      pthread_cond_wait(&pool->ready, &pool->mu);
    }
    if (pool->count == 0) {
      pthread_mutex_unlock(&pool->mu);
      return NULL;
    }
    task_t t = pool->ring[pool->head];
    pool->head = (pool->head + 1) % RING;
    pool->count--;
    pthread_mutex_unlock(&pool->mu);
    t.fn(t.arg);
  }
}

static void cpool_start(struct cpool *pool) {
  pool->head = 0;
  pool->count = 0;
  pool->stop = 0;
  pthread_mutex_init(&pool->mu, NULL);
  pthread_cond_init(&pool->ready, NULL);
  pthread_create(&pool->thread, NULL, cpool_main, pool);
}

/* Puts a task on the ring and wakes the pool thread. */
static void cpool_submit(struct cpool *pool, task_fn fn, void *arg) {
  pthread_mutex_lock(&pool->mu);
  task_t *slot = &pool->ring[(pool->head + pool->count) % RING];
  slot->fn = fn;
  slot->arg = arg;
  pool->count++;
  pthread_cond_signal(&pool->ready);
  pthread_mutex_unlock(&pool->mu);
}

/* Wakes the pool thread without a task, then waits for it. */
static void cpool_stop(struct cpool *pool) {
  pthread_mutex_lock(&pool->mu);
  pool->stop = 1;
  pthread_cond_broadcast(&pool->ready);
  pthread_mutex_unlock(&pool->mu);
  pthread_join(pool->thread, NULL);
  pthread_cond_destroy(&pool->ready);
  pthread_mutex_destroy(&pool->mu);
}

static task_fn find_task(const char *name) {
  size_t i;
  for (i = 0; i < sizeof(kTasks) / sizeof(kTasks[0]); i++) {
    if (strcmp(kTasks[i].name, name) == 0) {
      return kTasks[i].fn;
    }
  }
  return NULL;
}

/* Runs a task from the table on the pool thread. */
static void cpool_run_named(struct cpool *pool, const char *name, int *value) {
  task_fn fn = find_task(name);
  if (fn != NULL) {
    cpool_submit(pool, fn, value);
  }
}

/* Runs a task from the table on this thread. */
static void run_local(const char *name, int *value) {
  size_t i;
  for (i = 0; i < sizeof(kTasks) / sizeof(kTasks[0]); i++) {
    if (strcmp(kTasks[i].name, name) == 0) {
      kTasks[i].fn(value);
    }
  }
}

int cpool_demo(void) {
  static struct cpool pool;
  int a = 1;
  int b = 3;
  cpool_start(&pool);
  cpool_run_named(&pool, "add", &a);
  cpool_run_named(&pool, "double", &b);
  cpool_stop(&pool);
  run_local("double", &a);
  return a + b;
}
