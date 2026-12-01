-- Sure (we-promise/sure) → Agentum Finance: one JSON document on stdout, for
-- POST /api/finance/import/sure. Run it against Sure's Postgres, e.g.
--   docker exec -i sure-db-1 sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB" -At' < scripts/finance-sure-export.sql > sure.json
-- Manual accounts only: transactions and valuations come over (trades and holdings don't), with
-- categories, transfers, budgets and rules, and Sure's daily balances so the import can check
-- every account's balance on every day against its own.
SELECT json_build_object(
  'source', 'sure',
  'exported_at', now(),
  'accounts', (SELECT coalesce(json_agg(json_build_object(
      'id', a.id, 'name', a.name, 'accountable_type', a.accountable_type, 'subtype', a.subtype, 'currency', a.currency,
      'status', a.status, 'institution_name', a.institution_name, 'notes', a.notes, 'balance', a.balance::text, 'created_at', a.created_at
    ) ORDER BY a.created_at), '[]') FROM accounts a WHERE a.status IN ('active', 'draft', 'disabled')),
  'categories', (SELECT coalesce(json_agg(json_build_object(
      'id', c.id, 'name', c.name, 'color', c.color, 'lucide_icon', c.lucide_icon, 'parent_id', c.parent_id, 'classification', c.classification_unused
    ) ORDER BY c.name), '[]') FROM categories c),
  'entries', (SELECT coalesce(json_agg(json_build_object(
      'id', e.id, 'account_id', e.account_id, 'date', e.date, 'amount', e.amount::text, 'currency', e.currency, 'name', e.name,
      'notes', e.notes, 'excluded', e.excluded, 'entryable_type', e.entryable_type, 'created_at', e.created_at,
      'valuation_kind', v.kind, 'transaction_kind', t.kind, 'category_id', t.category_id, 'merchant', m.name, 'transfer_id', t.transfer_id
    ) ORDER BY e.date, e.created_at), '[]')
    FROM entries e
    LEFT JOIN valuations v ON e.entryable_type = 'Valuation' AND v.id = e.entryable_id
    LEFT JOIN transactions t ON e.entryable_type = 'Transaction' AND t.id = e.entryable_id
    LEFT JOIN merchants m ON m.id = t.merchant_id),
  'transfers', (SELECT coalesce(json_agg(json_build_object(
      'id', tr.id, 'status', tr.status, 'notes', tr.notes,
      'outflow_entry_id', (SELECT e.id FROM entries e WHERE e.entryable_type = 'Transaction' AND e.entryable_id = tr.outflow_transaction_id),
      'inflow_entry_id', (SELECT e.id FROM entries e WHERE e.entryable_type = 'Transaction' AND e.entryable_id = tr.inflow_transaction_id)
    )), '[]') FROM transfers tr),
  'budgets', (SELECT coalesce(json_agg(json_build_object(
      'id', b.id, 'start_date', b.start_date, 'end_date', b.end_date, 'budgeted_spending', b.budgeted_spending::text,
      'expected_income', b.expected_income::text, 'currency', b.currency,
      'categories', (SELECT coalesce(json_agg(json_build_object('category_id', bc.category_id, 'budgeted_spending', bc.budgeted_spending::text,
          'rollover_enabled', bc.rollover_enabled)), '[]') FROM budget_categories bc WHERE bc.budget_id = b.id)
    ) ORDER BY b.start_date), '[]') FROM budgets b),
  'rules', (SELECT coalesce(json_agg(json_build_object(
      'id', r.id, 'name', r.name, 'resource_type', r.resource_type, 'active', r.active, 'position', r.position,
      'effective_date', r.effective_date, 'stop_processing', r.stop_processing,
      'conditions', (SELECT coalesce(json_agg(json_build_object('id', rc.id, 'parent_id', rc.parent_id, 'condition_type', rc.condition_type,
          'operator', rc.operator, 'value', rc.value)), '[]') FROM rule_conditions rc WHERE rc.rule_id = r.id),
      'actions', (SELECT coalesce(json_agg(json_build_object('action_type', ra.action_type, 'value', ra.value)), '[]') FROM rule_actions ra WHERE ra.rule_id = r.id)
    ) ORDER BY r.position), '[]') FROM rules r),
  'balances', (SELECT coalesce(json_agg(json_build_object('account_id', bl.account_id, 'date', bl.date, 'balance', bl.balance::text)), '[]')
    FROM balances bl JOIN accounts a ON a.id = bl.account_id AND bl.currency = a.currency)
);
