Feature: Withdrawals in the admin UI
  A withdrawal can be held as pending from the admin forms. Its transaction
  page then has Post and Void, and shows where the money goes.

  Scenario: A pending PB withdrawal is posted from its page
    Given a "health" account exists for holder "wd-ui-ann-01" with origin IFSC "HDFC0052001" and account number "9052001001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I open the withdrawal form for the PB account
    And I fill the withdrawal form with 2000 paisa
    And I select "Hold as pending" mode
    And I fill the withdrawal destination with IFSC "HDFC0009999" and account "XXXXXX1234"
    And I submit the withdrawal form
    Then the transaction detail should show type "Withdrawal (Pending)"
    And the transaction detail status should be "pending"
    And the transaction detail should show destination "HDFC0009999 · XXXXXX1234"
    When I click the Post button
    Then the transaction detail status should be "settled"
    And the PB account page shows available self as "30.00"

  Scenario: A pending normal-account withdrawal is voided from its page
    Given a normal account exists for holder "wd-ui-bea-01"
    And the normal account has balance 5000
    When I open the withdrawal form for the normal account
    And I fill the withdrawal form with 2000 paisa
    And I select "Hold as pending" mode
    And I fill the withdrawal destination with VPA "holder@okbank"
    And I submit the withdrawal form
    Then the transaction detail status should be "pending"
    And the transaction detail should show destination "holder@okbank"
    When I click the Void button
    Then the transaction detail status should be "voided"
    And the normal account page shows available balance as "50.00"

  Scenario: A withdrawal with a malformed destination IFSC shows the error and keeps what was entered
    Given a "health" account exists for holder "wd-ui-cid-01" with origin IFSC "HDFC0052003" and account number "9052003001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I open the withdrawal form for the PB account
    And I fill the withdrawal form with 1000 paisa
    And I select "Hold as pending" mode
    And I fill the withdrawal timeout with "90"
    And I fill the withdrawal destination with IFSC "HDFC1234" and account "XXXXXX1234"
    And I submit the withdrawal form
    Then the withdrawal form shows an error containing "destination_ifsc"
    And the withdrawal form keeps amount 1000, timeout "90", IFSC "HDFC1234", account "XXXXXX1234" and "Hold as pending" selected
    And the PB account page shows available self as "50.00"

  Scenario: A withdrawal form sent twice withdraws once
    Given a normal account exists for holder "wd-ui-dov-01"
    And the normal account has balance 5000
    When I open the withdrawal form for the normal account
    And I send the withdrawal form twice with amount 2000
    Then the normal account page shows available balance as "30.00"
