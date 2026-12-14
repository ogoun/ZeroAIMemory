-- user DB, 0.0.40: устойчивый необязательный ключ шага посредника.
-- Повтор доставки с тем же step_id не зависит от seq и перемаскированного содержимого;
-- старые строки с NULL сохраняют сравнение по полям. Ключ уникален только внутри сессии.
ALTER TABLE session_steps ADD COLUMN step_id TEXT;
CREATE UNIQUE INDEX session_steps_step_id ON session_steps(session_id, step_id)
  WHERE step_id IS NOT NULL;
